//! What a project fixes about how it is built: its `fastex.toml`, and the same settings
//! given on the command line or by the editor.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

use crate::format::Format;

pub const FILE_NAME: &str = "fastex.toml";

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Settings {
    /// The root document; inferred from the open files when unset.
    pub main: Option<PathBuf>,
    /// The format; detected from the root document when unset.
    pub format: Option<Format>,
    /// Where the PDF is put and other runs of TeX on the document write their files,
    /// relative to the root document's directory. It is searched as pdfTeX searches its
    /// `-output-directory`.
    pub output_directory: Option<String>,
    /// Whether formatting refills paragraphs; it does when unset.
    pub refill_paragraphs: Option<bool>,
    /// The column that formatting ends lines before; 80 when unset.
    pub line_width: Option<NonZeroU32>,
}

impl Settings {
    /// These settings, with those left unset taken from `fallback`.
    pub fn or(self, fallback: Settings) -> Settings {
        Settings {
            main: self.main.or(fallback.main),
            format: self.format.or(fallback.format),
            output_directory: self.output_directory.or(fallback.output_directory),
            refill_paragraphs: self.refill_paragraphs.or(fallback.refill_paragraphs),
            line_width: self.line_width.or(fallback.line_width),
        }
    }

    /// The settings of the project `file` belongs to: those in the nearest `fastex.toml`
    /// in its directory or above, or none when there is no such file.
    pub fn of_project(file: &Path) -> Result<Settings> {
        for dir in file.ancestors().skip(1) {
            let path = dir.join(FILE_NAME);
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
            };
            let mut settings: Settings =
                toml::from_str(&text).map_err(|error| anyhow!("{}: {}", path.display(), error.to_string().trim()))?;
            settings.main = settings.main.map(|main| dir.join(main));
            return Ok(settings);
        }
        Ok(Settings::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_file_at_or_above_a_source_sets_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let chapters = dir.path().join("paper/chapters");
        std::fs::create_dir_all(&chapters).unwrap();
        std::fs::write(dir.path().join(FILE_NAME), "format = \"plain\"\n").unwrap();
        std::fs::write(
            dir.path().join("paper").join(FILE_NAME),
            "main = \"main.tex\"\nformat = \"latex\"\noutput-directory = \"out\"\nrefill-paragraphs = false\nline-width = 100\n",
        )
        .unwrap();
        let expected = Settings {
            main: Some(dir.path().join("paper/main.tex")),
            format: Some(Format::Latex),
            output_directory: Some("out".to_string()),
            refill_paragraphs: Some(false),
            line_width: NonZeroU32::new(100),
        };
        assert_eq!(Settings::of_project(&chapters.join("one.tex")).unwrap(), expected);
        let outside = Settings { format: Some(Format::Plain), ..Settings::default() };
        assert_eq!(Settings::of_project(&dir.path().join("note.tex")).unwrap(), outside);
    }

    #[test]
    fn mistakes_are_reported_with_the_file_and_line() {
        let dir = tempfile::tempdir().unwrap();
        for (text, part) in [
            ("\noutput = \"out\"\n", "unknown field `output`"),
            ("\nformat = \"context\"\n", "context"),
            ("\nline-width = 0\n", "nonzero"),
            ("\nline-width = -80\n", "nonzero"),
            ("\nline-width = 80.5\n", "nonzero"),
            ("\nline-width = \"80\"\n", "nonzero"),
        ] {
            std::fs::write(dir.path().join(FILE_NAME), text).unwrap();
            let error = Settings::of_project(&dir.path().join("main.tex")).unwrap_err().to_string();
            assert!(error.contains("fastex.toml") && error.contains("line 2") && error.contains(part), "{error}");
        }
    }

    #[test]
    fn unset_settings_come_from_the_fallback() {
        let own = Settings { format: Some(Format::Plain), ..Settings::default() };
        let output_directory = Some("out".to_string());
        let fallback =
            Settings { format: Some(Format::Latex), output_directory: output_directory.clone(), ..Settings::default() };
        let expected = Settings { format: Some(Format::Plain), output_directory, ..Settings::default() };
        assert_eq!(own.or(fallback), expected);
    }
}
