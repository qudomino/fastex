//! Formats kept in memory: what `\dump` would write to a `.fmt` file, loaded into
//! fresh engines the way `pdftex -fmt` loads one.

use crate::codes;
use crate::cs::Interner;
use crate::engine::{Engine, Interaction, Stop};
use crate::font::Font;
use crate::input::FileSystem;
use crate::print::Selector;
use crate::state::Loc;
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
    etex_ex: bool,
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
}

impl std::fmt::Display for DumpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DumpError::NoDump => "the format source ended without reaching \\dump",
            DumpError::Fatal => "a fatal error stopped the format source before \\dump",
        })
    }
}

impl std::error::Error for DumpError {}

impl Engine {
    /// Runs `first_line` as `pdftex -ini` does when it makes a format, and keeps what
    /// `\dump` would store. The job is then closed, so its log is complete.
    pub fn dump_format(&mut self, first_line: &str) -> Result<Format, DumpError> {
        self.spans.enabled = false;
        let ran = (|| {
            self.begin_run(first_line)?;
            self.main_control()?;
            let dumping = self.cur_chr == 1;
            self.final_cleanup()?;
            Ok(dumping)
        })();
        let dumped = match ran {
            Ok(true) => Ok(self.snapshot_format()),
            Ok(false) | Err(Stop::End) => Err(DumpError::NoDump),
            Err(Stop::Fatal) => Err(DumpError::Fatal),
        };
        self.close_files_and_terminate();
        dumped
    }

    /// The part of pdfTeX's `store_fmt_file` that the job sees: the checks, the report
    /// on what the format holds, and the e-TeX state reset. Counts of TeX's string
    /// pool, `mem` and pdfTeX's object memory have no counterpart here and print as 0.
    pub(crate) fn store_fmt_file(&mut self) -> crate::engine::R<()> {
        if !self.save.is_empty() {
            self.print_err("You can't dump inside a group");
            self.help(&["`{...\\dump}' is a no-no."]);
            return Err(self.succumb());
        }
        let job = self.job_name.clone().unwrap_or_default();
        let date = self.date;
        let format_ident = format!(" (preloaded format={job} {}.{}.{})", date.year, date.month, date.day);
        self.out.selector =
            if self.interaction == Interaction::Batch { Selector::LOG_ONLY } else { Selector::TERM_AND_LOG };
        self.print_nl("Beginning to dump on file ");
        self.slow_print(&format!("{job}.fmt"));
        self.print_nl("");
        self.slow_print(&format_ident);
        self.st.write(Loc::IntPar(codes::ETEX_STATE_BASE as u16), 0, crate::state::LEVEL_ONE);
        self.print_ln();
        self.print_raw("0 strings of total length 0");
        self.print_ln();
        self.print_raw("0 memory locations dumped; current usage is 0&0");
        self.print_ln();
        self.print_int(self.cs.multiletter_count() as i32);
        self.print_raw(" multiletter control sequences");
        for f in 0..self.fonts.len() {
            self.print_nl("\\font");
            let id = self.font_id_text(f);
            self.print_esc(&id);
            self.print_char(b'=' as u32);
            let (name, area, size, dsize) = {
                let font = &self.fonts[f];
                (font.name.clone(), font.area.clone(), font.size, font.dsize)
            };
            self.print_file_name(&name, &area);
            if size != dsize {
                self.print_raw(" at ");
                self.print_scaled(size);
                self.print_raw("pt");
            }
        }
        self.print_ln();
        let words: usize = self.fonts.iter().map(|f| f.mem_words).sum();
        self.print_int(words as i32);
        self.print_raw(" words of font info for ");
        self.print_int(self.fonts.len() as i32 - 1);
        self.print_raw(" preloaded font");
        if self.fonts.len() != 2 {
            self.print_char(b's' as u32);
        }
        let exceptions = self.hyphenation.exception_count();
        self.print_ln();
        self.print_int(exceptions as i32);
        self.print_raw(" hyphenation exception");
        if exceptions != 1 {
            self.print_char(b's' as u32);
        }
        self.init_trie()?;
        let (trie_max, ops, per_language) = self.hyphenation.packed_statistics();
        self.print_nl("Hyphenation trie of length ");
        self.print_int(trie_max as i32);
        self.print_raw(" has ");
        self.print_int(ops as i32);
        self.print_raw(" op");
        if ops != 1 {
            self.print_char(b's' as u32);
        }
        self.print_raw(" out of ");
        self.print_int(crate::trie::TRIE_OP_SIZE as i32);
        for (language, count) in per_language {
            self.print_nl("  ");
            self.print_int(count as i32);
            self.print_raw(" for language ");
            self.print_int(language as i32);
        }
        self.print_ln();
        self.print_raw("0 words of pdfTeX memory");
        self.print_ln();
        self.print_int(self.pdf.objs.sys_obj_ptr);
        self.print_raw(" indirect objects");
        Ok(())
    }

    fn snapshot_format(&self) -> Format {
        Format {
            cs: self.cs.clone(),
            st: self.st.clone(),
            fonts: self.fonts.clone(),
            hyphenation: self.hyphenation.clone(),
            interaction: self.interaction,
            printable: self.out.printable,
            etex_ex: self.etex_ex,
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
        if !format.etex_ex {
            e.enter_compatibility_mode();
        }
        e.ini = false;
        e.fix_date_and_time();
        e
    }
}
