//! Formats kept in memory: what `\dump` would write to a `.fmt` file, loaded into
//! fresh engines the way `pdftex -fmt` loads one.

use crate::cmd::Cmd;
use crate::codes;
use crate::cs::Interner;
use crate::engine::{Engine, Interaction, Stop};
use crate::font::Font;
use crate::input::{FileSystem, InputLevel, LineState};
use crate::print::Selector;
use crate::state::State;
use crate::trie::Hyphenation;

/// The equivalents, control sequences, fonts and hyphenation tables of an engine
/// that reached `\dump`.
pub struct Format {
    cs: Interner,
    st: State,
    fonts: Vec<Font>,
    hyphenation: Hyphenation,
    interaction: Interaction,
    printable: [bool; 256],
    /// The job name at the time of the dump, which pdfTeX names the format after.
    pub name: String,
}

/// Why [`Engine::dump_format`] produced no format.
#[derive(Debug)]
pub enum DumpError {
    /// The job ended with `\end`, or stopped, before reaching `\dump`.
    NoDump,
    /// A fatal error ended the job.
    Fatal,
    /// The hyphenation trie did not fit.
    TrieOverflow,
}

impl std::fmt::Display for DumpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DumpError::NoDump => "the format source ended without reaching \\dump",
            DumpError::Fatal => "a fatal error stopped the format source before \\dump",
            DumpError::TrieOverflow => "the hyphenation patterns overflowed the trie at \\dump",
        })
    }
}

impl std::error::Error for DumpError {}

impl Engine {
    /// Runs `first_line` as `pdftex -ini` does when it makes a format, and keeps what
    /// `\dump` would store. The job is then closed, so its log is complete.
    pub fn dump_format(&mut self, first_line: &str) -> Result<Format, DumpError> {
        let first_line = first_line.trim_end_matches([' ', '\t']);
        if let InputLevel::File(f) = &mut self.cur {
            f.buf = first_line.chars().map(|c| c as u32).collect();
            f.state = LineState::NewLine;
            let elc = self.st.eqtb.int(codes::END_LINE_CHAR_CODE);
            Self::firm_up_line(f, elc, !(0..=255).contains(&elc));
        }
        self.first_line = first_line.to_string();
        self.out.selector =
            if self.interaction == Interaction::Batch { Selector::NO_PRINT } else { Selector::TERM_ONLY };
        let starts_with_escape =
            first_line.chars().next().is_some_and(|c| self.st.eqtb.cat(c as u32) == Cmd::ESCAPE.0 as i32);
        let ran = (|| {
            if !first_line.is_empty() && !starts_with_escape {
                self.start_input()?;
            }
            self.main_control()?;
            let dumping = self.cur_chr == 1;
            self.final_cleanup()?;
            Ok(dumping)
        })();
        let dumped = match ran {
            Ok(true) => self.init_trie().map_err(|_| DumpError::TrieOverflow).map(|()| self.snapshot_format()),
            Ok(false) | Err(Stop::End) => Err(DumpError::NoDump),
            Err(Stop::Fatal) => Err(DumpError::Fatal),
        };
        self.close_files_and_terminate();
        dumped
    }

    fn snapshot_format(&self) -> Format {
        Format {
            cs: self.cs.clone(),
            st: self.st.clone(),
            fonts: self.fonts.clone(),
            hyphenation: self.hyphenation.clone(),
            interaction: self.interaction,
            printable: self.out.printable,
            name: self.job_name.clone().unwrap_or_else(|| "texput".to_string()),
        }
    }

    /// A fresh engine whose job starts from `format`.
    pub fn from_format(format: &Format, fs: FileSystem) -> Engine {
        let mut e = Engine::new(fs);
        let journaling = e.st.journaling;
        e.cs = format.cs.clone();
        e.st = format.st.clone();
        e.st.journaling = journaling;
        e.fonts = format.fonts.clone();
        e.hyphenation = format.hyphenation.clone();
        e.interaction = format.interaction;
        e.out.printable = format.printable;
        e.fix_date_and_time();
        e
    }
}
