//! The formats the preview builds with, as TeX Live names and makes them.

use std::path::Path;

use anyhow::{Context, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, clap::ValueEnum)]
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

    pub fn detect(source: &Path) -> Result<Format> {
        let text = std::fs::read(source).with_context(|| format!("cannot read {}", source.display()))?;
        Ok(Format::detect_in(&String::from_utf8_lossy(&text)))
    }

    /// The format of the document `text`, when no format is chosen explicitly. It is
    /// the one a `%&name` first line names, which TeX Live's pdfTeX reads because it
    /// runs with `-parse-first-line`. Without such a line, or when it names a format
    /// other than `pdftex` and `pdflatex`, it is LaTeX if `text` declares a document
    /// class outside a comment, and plain TeX otherwise.
    pub fn detect_in(text: &str) -> Format {
        if let Some(format) = Format::requested_in(text).and_then(Format::named) {
            return format;
        }
        if fastex_lsp::root::declares_document_class(text) { Format::Latex } else { Format::Plain }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_line_naming_a_format_decides_it() {
        assert_eq!(Format::detect_in("%&pdflatex\n\\input story \\bye\n"), Format::Latex);
        assert_eq!(Format::detect_in("%&pdftex -translate-file=cp227\n\\documentclass{article}\n"), Format::Plain);
    }

    #[test]
    fn without_a_known_format_on_the_first_line_a_document_class_decides_it() {
        assert_eq!(Format::requested_in("%&-translate-file=il2-pl\n"), None);
        assert_eq!(Format::detect_in("%&-translate-file=il2-pl\n\\documentclass{article}\n"), Format::Latex);
        assert_eq!(Format::detect_in("%&xelatex\n\\documentclass{article}\n"), Format::Latex);
        assert_eq!(Format::detect_in("% a comment\n%&pdflatex\n\\bye\n"), Format::Plain);
    }
}
