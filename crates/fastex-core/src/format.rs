//! Formats kept in memory: what `\dump` would write to a `.fmt` file, loaded into
//! fresh engines the way `pdftex -fmt` loads one.

use crate::codes;
use crate::cs::Interner;
use crate::engine::{Engine, Interaction, Stop};
use crate::fmtfile::{LoadError, Reader, Unsavable, Writer};
use crate::hash::H128;
use crate::input::{FileSystem, Lookup};
use crate::print::Selector;
use crate::state::Loc;
use crate::state::State;
use crate::stretched::Fonts;
use crate::trie::Hyphenation;

/// The equivalents, control sequences, fonts and hyphenation tables of an engine
/// that reached `\dump`.
pub struct Format {
    cs: Interner,
    st: State,
    fonts: Fonts,
    hyphenation: Hyphenation,
    interaction: Interaction,
    printable: [bool; 256],
    etex_ex: bool,
    /// The job name at the time of the dump, which pdfTeX names the format after.
    pub name: String,
    /// What the engine that made the format looked up and read.
    pub inputs: FormatInputs,
}

/// Everything a format's build depended on outside the engine: each name looked up,
/// with what it resolved to or that nothing was found, and each file read, with a
/// hash of its contents. A saved format is used only while all of them are the same.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormatInputs {
    pub lookups: Vec<Lookup>,
    pub reads: Vec<(String, Option<H128>)>,
}

impl FormatInputs {
    fn of(fs: &FileSystem) -> FormatInputs {
        let mut lookups = fs.lookups();
        let mut seen = rustc_hash::FxHashSet::default();
        lookups.retain(|l| seen.insert(l.key.clone()));
        let reads = fs.reads_since(0).into_iter().filter(|r| !r.written);
        let mut reads: Vec<(String, Option<H128>)> = reads
            .map(|r| {
                let hash = r.bytes().map(|b| contents_hash(&b));
                (r.name, hash)
            })
            .collect();
        let mut seen = rustc_hash::FxHashSet::default();
        reads.retain(|r| seen.insert(r.clone()));
        FormatInputs { lookups, reads }
    }

    /// The first input that `fs` now resolves or reads differently, if any.
    pub fn first_change(&self, fs: &FileSystem) -> Option<String> {
        for l in &self.lookups {
            match fs.look_up_again(&l.key) {
                Some(found) if found == l.found => {}
                Some(found) => return Some(format!("{} now finds {found:?}, not {:?}", l.key, l.found)),
                None => return Some(format!("{} is a lookup of no known kind", l.key)),
            }
        }
        for (name, hash) in &self.reads {
            if fs.contents(name).as_deref().map(contents_hash) != *hash {
                return Some(format!("{name} has changed"));
            }
        }
        None
    }
}

fn contents_hash(data: &[u8]) -> H128 {
    let h = xxhash_rust::xxh3::xxh3_128(data);
    H128(h as u64, (h >> 64) as u64)
}

/// Identifies the program that runs the engine, so that a format saved by one build is
/// never loaded by another, whose engine may store a different state.
pub fn engine_build() -> H128 {
    static BUILD: std::sync::OnceLock<H128> = std::sync::OnceLock::new();
    *BUILD.get_or_init(|| {
        let exe = std::env::current_exe().and_then(std::fs::read);
        exe.map_or(H128::default(), |bytes| contents_hash(&bytes))
    })
}

const FORMAT_FILE_MAGIC: &[u8] = b"fastex format\n";

/// Why [`Format::load`] gave no format.
#[derive(Debug)]
pub enum FormatFileError {
    NotAFormat,
    OtherEngineBuild,
    InputChanged(String),
    Damaged(LoadError),
}

impl std::fmt::Display for FormatFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FormatFileError::NotAFormat => f.write_str("the file is not a format saved by fastex"),
            FormatFileError::OtherEngineBuild => f.write_str("the format was saved by another build of fastex"),
            FormatFileError::InputChanged(what) => write!(f, "an input of the format's build changed: {what}"),
            FormatFileError::Damaged(e) => write!(f, "the saved format is damaged: {e}"),
        }
    }
}

impl std::error::Error for FormatFileError {}

impl From<LoadError> for FormatFileError {
    fn from(e: LoadError) -> FormatFileError {
        FormatFileError::Damaged(e)
    }
}

impl Format {
    /// The format as a file: the engine build and the inputs it depended on, then the
    /// format itself.
    pub fn save(&self) -> Result<Vec<u8>, Unsavable> {
        let mut w = Writer::default();
        w.put(FORMAT_FILE_MAGIC);
        w.save(&engine_build());
        w.save(&self.inputs.lookups.iter().map(|l| (&l.key, &l.found)).collect::<Vec<_>>());
        w.save(&self.inputs.reads);
        w.save(&self.cs);
        w.save(&self.st);
        w.save(&self.fonts);
        w.save(&self.hyphenation);
        w.save(&(self.interaction as u8));
        w.save(&self.printable);
        w.save(&self.etex_ex);
        w.save(&self.name);
        match w.unsavable {
            Some(what) => Err(Unsavable(what)),
            None => Ok(w.bytes),
        }
    }

    /// A format saved by [`Format::save`], if this build of the engine saved it and
    /// every input of its build is unchanged in `fs`.
    pub fn load(bytes: &[u8], fs: &FileSystem) -> Result<Format, FormatFileError> {
        let rest = bytes.strip_prefix(FORMAT_FILE_MAGIC).ok_or(FormatFileError::NotAFormat)?;
        let mut r = Reader::new(rest);
        if r.load::<H128>()? != engine_build() {
            return Err(FormatFileError::OtherEngineBuild);
        }
        let lookups: Vec<(String, Option<String>)> = r.load()?;
        let lookups = lookups.into_iter().map(|(key, found)| Lookup { key, found }).collect();
        let inputs = FormatInputs { lookups, reads: r.load()? };
        if let Some(change) = inputs.first_change(fs) {
            return Err(FormatFileError::InputChanged(change));
        }
        let format = Format {
            cs: r.load()?,
            st: r.load()?,
            fonts: r.load()?,
            hyphenation: r.load()?,
            interaction: match r.load::<u8>()? {
                0 => Interaction::Batch,
                1 => Interaction::Nonstop,
                2 => Interaction::Scroll,
                3 => Interaction::ErrorStop,
                _ => return Err(LoadError::Invalid("interaction mode").into()),
            },
            printable: r.load()?,
            etex_ex: r.load()?,
            name: r.load()?,
            inputs,
        };
        if !r.at_end() {
            return Err(LoadError::Invalid("end of file").into());
        }
        Ok(format)
    }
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
            Err(Stop::Fatal | Stop::Interrupted) => Err(DumpError::Fatal),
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
        let fonts: Vec<usize> = std::iter::once(0).chain(self.st.fonts_made.in_order()).collect();
        for &f in &fonts {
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
        let words: usize = fonts.iter().map(|&f| self.fonts[f].mem_words).sum();
        self.print_int(words as i32);
        self.print_raw(" words of font info for ");
        self.print_int(fonts.len() as i32 - 1);
        self.print_raw(" preloaded font");
        if fonts.len() != 2 {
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
        let mut st = self.st.clone();
        st.forget_journal();
        Format {
            cs: self.cs.clone(),
            st,
            fonts: self.fonts.clone(),
            hyphenation: self.hyphenation.clone(),
            interaction: self.interaction,
            printable: self.out.printable,
            etex_ex: self.etex_ex,
            name: self.job_name.clone().unwrap_or_else(|| "texput".to_string()),
            inputs: FormatInputs::of(&self.fs),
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
