//! The formats the preview builds with, as TeX Live names and makes them.

use std::path::Path;

use serde::Deserialize;

use crate::root::{ReadSource, declares_document_class};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Latex,
    Plain,
}

impl Format {
    /// The program name TeX Live runs the format as. It names the format file, selects
    /// the kpathsea search paths (`TEXINPUTS.pdflatex` and the like) and names the
    /// program in pdfTeX's warnings.
    pub fn progname(self) -> &'static str {
        match self {
            Format::Plain => "pdftex",
            Format::Latex => "pdflatex",
        }
    }

    /// The `.ini` file TeX Live's fmtutil makes the format from.
    pub fn ini_file(self) -> &'static str {
        match self {
            Format::Plain => "pdfetex.ini",
            Format::Latex => "pdflatex.ini",
        }
    }

    /// The format of the document `path`, whose contents are `text`, when none is chosen
    /// explicitly. It is the one a `%&name` first line names, which TeX Live's pdfTeX
    /// reads because it runs with `-parse-first-line`. Without such a line, or when it
    /// names a format other than `pdftex` and `pdflatex`, it is LaTeX if the document
    /// declares a document class (see [`declares_document_class`]), and plain TeX
    /// otherwise.
    pub fn detect(path: &Path, text: &str, read: &ReadSource) -> Format {
        if let Some(format) = Format::requested_in(text).and_then(Format::named) {
            return format;
        }
        if declares_document_class(path, text, read) { Format::Latex } else { Format::Plain }
    }

    /// The format a `%&name` first line names, read as web2c's `parse_first_line`
    /// reads it: `name` is the first word after `%&`, unless that word starts with `-`.
    pub fn requested_in(text: &str) -> Option<&str> {
        let rest = text.lines().next()?.strip_prefix("%&")?;
        let name = rest.trim_start_matches(' ').split(' ').next()?;
        (!name.is_empty() && !name.starts_with('-')).then_some(name)
    }

    pub fn named(progname: &str) -> Option<Format> {
        [Format::Plain, Format::Latex].into_iter().find(|f| f.progname() == progname)
    }
}

impl std::str::FromStr for Format {
    type Err = String;

    fn from_str(name: &str) -> Result<Format, String> {
        match name {
            "latex" => Ok(Format::Latex),
            "plain" => Ok(Format::Plain),
            _ => Err("expected `latex` or `plain`".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(text: &str) -> Format {
        let read = |path: &Path| path.ends_with("preamble.tex").then(|| "\\documentclass{article}\n".into());
        Format::detect(Path::new("/nowhere/main.tex"), text, &read)
    }

    #[test]
    fn a_document_class_in_an_input_file_makes_a_document_latex() {
        assert_eq!(detect("\\input{preamble.tex}\n\\begin{document}\n"), Format::Latex);
        assert_eq!(detect("%&pdftex\n\\input{preamble.tex}\n"), Format::Plain);
        assert_eq!(detect("\\input story \\bye\n"), Format::Plain);
    }

    #[test]
    fn a_first_line_naming_a_format_decides_it() {
        assert_eq!(detect("%&pdflatex\n\\input story \\bye\n"), Format::Latex);
        assert_eq!(detect("%&pdftex -translate-file=cp227\n\\documentclass{article}\n"), Format::Plain);
    }

    #[test]
    fn without_a_known_format_on_the_first_line_a_document_class_decides_it() {
        assert_eq!(Format::requested_in("%&-translate-file=il2-pl\n"), None);
        assert_eq!(detect("%&-translate-file=il2-pl\n\\documentclass{article}\n"), Format::Latex);
        assert_eq!(detect("%&xelatex\n\\documentclass{article}\n"), Format::Latex);
        assert_eq!(detect("% a comment\n%&pdflatex\n\\bye\n"), Format::Plain);
    }
}
