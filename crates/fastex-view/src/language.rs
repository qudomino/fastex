//! Turns the engine's provenance record into the language server's
//! [`Analysis`], on the engine thread, after a build's pages are published.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use fastex_core::cmd::Cmd;
use fastex_core::cs::CsName;
use fastex_core::engine::Engine as Tex;
use fastex_core::input::FileRead;
use fastex_core::mathmode::{class_of_math_code, math_class};
use fastex_core::provenance::{Event, ProvenanceLog, RecordedMeaning};
use fastex_core::state::Meaning;
use fastex_core::token::{CsId, Macro};
use fastex_display::runs::GlyphText;
use fastex_display::spans::{FileIndex, SpanTable};
use fastex_display::{FaceId, FontId, FontInstance, GlyphId, GlyphSource, ItemKind, Outline, Page, SP_PER_BP};
use fastex_font::FontStore;
use fastex_kpse::{self as kpse, Kpse};
use fastex_lsp::analysis::{
    Analysis, Library, MathClass, MeaningId, MeaningInfo, MeaningKind, NameId, NamePattern, Typeset,
};
use fastex_lsp::arguments::Params;
use fastex_lsp::syntax::TokKind;

/// How much of a macro's text a meaning keeps.
const MEANING_LIMIT: usize = 2000;

/// Commands TeX accepts only in math mode (`insert_dollar_sign` in tex.web).
const MATH_ONLY: &[Cmd] = &[
    Cmd::SUP_MARK,
    Cmd::SUB_MARK,
    Cmd::MATH_CHAR_NUM,
    Cmd::MATH_GIVEN,
    Cmd::MATH_COMP,
    Cmd::DELIM_NUM,
    Cmd::LEFT_RIGHT,
    Cmd::ABOVE,
    Cmd::RADICAL,
    Cmd::MATH_STYLE,
    Cmd::MATH_CHOICE,
    Cmd::VCENTER,
    Cmd::NON_SCRIPT,
    Cmd::MKERN,
    Cmd::LIMIT_SWITCH,
    Cmd::MSKIP,
    Cmd::MATH_ACCENT,
    Cmd::EQ_NO,
];

/// Where a format assigned each meaning, by name.
pub type FormatSites = HashMap<Arc<str>, (PathBuf, u32, u32)>;

/// The last assignment to each name in a format's own run.
pub fn format_sites(engine: &mut Tex, dir: &Path) -> FormatSites {
    let log = engine.provenance_log();
    let mut sites = FormatSites::new();
    for e in log.record.entries() {
        if let Event::Define { name, site, implicit: false, .. } = e
            && let Some(name) = name_of(engine, CsId(name))
            && let Some(file) = log.file_name(site.file)
        {
            sites.insert(name, (resolve(dir, file), site.line, site.column));
        }
    }
    sites
}

pub(crate) fn name_of(engine: &Tex, cs: CsId) -> Option<Arc<str>> {
    match engine.cs.name(cs) {
        CsName::Active(c) => Some(format!("\0{}", char::from_u32(*c).unwrap_or(char::REPLACEMENT_CHARACTER)).into()),
        CsName::Single(_) | CsName::Multi(_) => Some(engine.cs_text(cs).into()),
        CsName::Frozen(..) | CsName::FontId(..) => None,
    }
}

pub(crate) fn resolve(dir: &Path, name: &str) -> PathBuf {
    let path = Path::new(name);
    if path.is_absolute() { path.to_path_buf() } else { dir.join(name.strip_prefix("./").unwrap_or(name)) }
}

fn register_of(text: &str) -> Option<(Arc<str>, u32)> {
    let rest = text.strip_prefix('\\')?;
    let digits = rest.find(|c: char| c.is_ascii_digit())?;
    let (kind, number) = rest.split_at(digits);
    let registers = ["count", "dimen", "skip", "muskip", "toks", "box"];
    (registers.contains(&kind) && number.chars().all(|c| c.is_ascii_digit()))
        .then(|| (Arc::from(kind), number.parse().unwrap_or(0)))
}

fn params_of(engine: &Tex, mac: &Macro, text: &str) -> Params {
    let mut params = Params { long: mac.flags.long(), ..Params::default() };
    for &t in &mac.toks[..(mac.body_start as usize).min(mac.toks.len())] {
        let token = match t.as_cs().map(|cs| (cs, engine.cs.name(cs))) {
            Some((_, CsName::Active(c))) => TokKind::Active(*c as u8),
            Some((cs, _)) => TokKind::Cs(engine.cs_text(cs)),
            None if t.cmd() == Cmd::MATCH => {
                params.delimiters.push(Vec::new());
                continue;
            }
            None if t.cmd() == Cmd::END_MATCH => break,
            None => TokKind::Char { cat: t.cmd().0, ch: t.chr() as u8 },
        };
        params.delimiters.last_mut().unwrap_or(&mut params.before).push(token);
    }
    let after = text.find("macro:").map_or(0, |i| i + "macro:".len());
    params.text = text[after..].split("->").next().unwrap_or_default().to_string();
    params
}

/// The files on TeX's search path, by extension, listed when first asked for.
struct TexLibrary {
    kpse: Kpse,
    listed: Mutex<HashMap<String, Arc<[String]>>>,
}

impl Library for TexLibrary {
    fn names(&self, extension: &str) -> Arc<[String]> {
        let mut listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(names) = listed.get(extension) {
            return names.clone();
        }
        let names: Arc<[String]> = self.kpse.names_with_suffix(&format!(".{extension}"), kpse::Format::Tex).into();
        listed.insert(extension.to_string(), names.clone());
        names
    }
}

fn class_of_character(engine: &Tex, c: u32) -> MathClass {
    let (math_code, delimiter_code) = engine.st.eqtb.math_codes_unnoted(c);
    match class_of_math_code(math_code) {
        MathClass::Opening | MathClass::Closing if delimiter_code < 0 => MathClass::Ordinary,
        class => class,
    }
}

/// The names and meanings seen so far, kept across builds so that a build only
/// renders the meanings that are new.
#[derive(Default)]
pub struct Exporter {
    names: Vec<Arc<str>>,
    /// For each control sequence, its index in `names`, or `UNNAMED`.
    names_of: Vec<NameId>,
    /// By the numbers the engine's record gives meanings.
    meanings: Vec<Option<Arc<MeaningInfo>>>,
    /// How many meanings were left after the last [`Exporter::forget_dead_meanings`].
    kept: usize,
    initial: Vec<(NameId, MeaningId)>,
    initial_catcodes: Option<Arc<[u8; 256]>>,
    initial_sites: HashMap<NameId, (PathBuf, u32, u32)>,
    library: Option<Arc<dyn Library>>,
}

const UNNAMED: NameId = NameId::MAX;

impl Exporter {
    /// Records the meanings `engine` has before its first job: the format's.
    pub fn start(engine: &mut Tex, sites: &FormatSites) -> Exporter {
        let library = engine
            .fs
            .kpse
            .clone()
            .map(|kpse| -> Arc<dyn Library> { Arc::new(TexLibrary { kpse, listed: Mutex::default() }) });
        let mut x = Exporter { library, ..Exporter::default() };
        for id in 0..engine.cs.len() as u32 {
            let cs = CsId(id);
            let meaning = engine.meaning(cs).clone();
            if meaning.cmd() == Cmd::UNDEFINED_CS {
                continue;
            }
            let Some(name) = x.name(engine, cs) else { continue };
            let m = engine.prov.meaning(RecordedMeaning { meaning, text: None });
            x.describe(engine, m);
            x.initial.push((name, m));
            if let Some(site) = sites.get(&x.names[name as usize]) {
                x.initial_sites.insert(name, site.clone());
            }
        }
        x.kept = engine.prov.meanings.len();
        let mut table = [0u8; 256];
        for (c, t) in table.iter_mut().enumerate() {
            *t = engine.st.eqtb.cat(c as u32) as u8;
        }
        x.initial_catcodes = Some(Arc::new(table));
        x
    }

    #[inline]
    fn name(&mut self, engine: &Tex, cs: CsId) -> Option<NameId> {
        match self.names_of.get(cs.0 as usize) {
            Some(&name) if name != UNNAMED => Some(name),
            _ => self.add_name(engine, cs),
        }
    }

    fn add_name(&mut self, engine: &Tex, cs: CsId) -> Option<NameId> {
        let i = cs.0 as usize;
        if i >= self.names_of.len() {
            self.names_of.resize(i + 1, UNNAMED);
        }
        self.names.push(name_of(engine, cs)?);
        self.names_of[i] = (self.names.len() - 1) as NameId;
        Some(self.names_of[i])
    }

    /// Spells out the meaning the engine's record gives the number `id`, unless that was
    /// done before.
    #[inline]
    fn describe(&mut self, engine: &mut Tex, id: MeaningId) {
        if self.meanings.get(id as usize).is_none_or(Option::is_none) {
            self.add_meaning(engine, id);
        }
    }

    /// Whether an analysis would give `meaning` as `wanted`.
    pub(crate) fn spells_out_as(&mut self, engine: &mut Tex, meaning: &Meaning, wanted: &MeaningInfo) -> bool {
        let info = self.spell_out(engine, &RecordedMeaning { meaning: meaning.clone(), text: None });
        info.kind == wanted.kind && info.text == wanted.text && info.refs == wanted.refs
    }

    fn add_meaning(&mut self, engine: &mut Tex, id: MeaningId) {
        let m = engine.prov.meaning_of(id).clone();
        let info = self.spell_out(engine, &m);
        if id as usize >= self.meanings.len() {
            self.meanings.resize(id as usize + 1, None);
        }
        self.meanings[id as usize] = Some(Arc::new(info));
    }

    fn spell_out(&mut self, engine: &mut Tex, m: &RecordedMeaning) -> MeaningInfo {
        let text = engine.recorded_meaning_text(m, MEANING_LIMIT);
        let cmd = m.meaning.cmd();
        let register = register_of(&text);
        let kind = match &m.meaning {
            Meaning::Macro(_) => MeaningKind::Macro,
            _ if cmd == Cmd::UNDEFINED_CS => MeaningKind::Undefined,
            _ if cmd == Cmd::RELAX => MeaningKind::Relax,
            _ if cmd == Cmd::SET_FONT => MeaningKind::Font,
            _ if cmd == Cmd::CHAR_GIVEN || cmd == Cmd::MATH_GIVEN => MeaningKind::CharCode,
            _ if cmd <= Cmd::MAX_CHAR_CODE => MeaningKind::Character,
            _ if register.is_some() => MeaningKind::Register,
            _ => MeaningKind::Primitive,
        };
        let params = match &m.meaning {
            Meaning::Macro(mac) => Some(params_of(engine, mac, &text)),
            _ => None,
        };
        let (refs, csname_patterns) = match &m.meaning {
            Meaning::Macro(mac) => self.body_names(engine, mac),
            _ => (Vec::new(), Vec::new()),
        };
        let only_refs = matches!(&m.meaning, Meaning::Macro(mac)
            if mac.toks.len() - (mac.body_start as usize).min(mac.toks.len()) == refs.len());
        let math_only = !matches!(m.meaning, Meaning::Macro(_)) && MATH_ONLY.contains(&cmd);
        let chr = m.meaning.chr();
        let atom = match &m.meaning {
            Meaning::Macro(_) => None,
            _ if cmd == Cmd::MATH_GIVEN => Some(class_of_math_code(chr as i32)),
            _ if cmd == Cmd::MATH_COMP || cmd == Cmd::LEFT_RIGHT => Some(math_class(chr as u8)),
            _ if matches!(cmd, Cmd::CHAR_GIVEN | Cmd::RADICAL | Cmd::MATH_ACCENT | Cmd::VCENTER) => {
                Some(MathClass::Ordinary)
            }
            _ => None,
        };
        let text = text.into();
        MeaningInfo { text, kind, math_only, atom, params, register, refs, only_refs, csname_patterns }
    }

    /// The control sequences a macro's body names, and the names it builds with
    /// `\csname` from literal characters around one parameter.
    fn body_names(&mut self, engine: &Tex, mac: &Macro) -> (Vec<NameId>, Vec<NamePattern>) {
        let body = &mac.toks[(mac.body_start as usize).min(mac.toks.len())..];
        let mut refs = Vec::new();
        let mut patterns = Vec::new();
        let mut i = 0;
        while i < body.len() {
            let t = body[i];
            i += 1;
            if !t.is_cs() {
                continue;
            }
            if engine.cs_text(t.cs_id()) == "csname" && !matches!(engine.cs.name(t.cs_id()), CsName::Frozen(..)) {
                let mut prefix = String::new();
                let mut suffix = String::new();
                let mut parameters = 0;
                let mut ok = false;
                while i < body.len() {
                    let u = body[i];
                    i += 1;
                    if u.is_cs() {
                        ok = engine.cs_text(u.cs_id()) == "endcsname";
                        break;
                    }
                    if u.cmd() == Cmd::OUT_PARAM {
                        parameters += 1;
                    } else if let Some(c) = char::from_u32(u.chr()) {
                        if parameters == 0 { prefix.push(c) } else { suffix.push(c) }
                    }
                }
                if ok && parameters == 1 {
                    patterns.push((Arc::from(prefix.as_str()), Arc::from(suffix.as_str())));
                }
                continue;
            }
            if let Some(name) = self.name(engine, t.cs_id())
                && !refs.contains(&name)
            {
                refs.push(name);
            }
        }
        (refs, patterns)
    }

    /// Drops the meanings that neither the engine's record nor `log` holds any more,
    /// once they may be half of all: every build makes new macros.
    fn forget_dead_meanings(&mut self, engine: &mut Tex, log: &ProvenanceLog) {
        if engine.prov.meanings.len() < 2 * self.kept + 1000 {
            return;
        }
        engine.prov.forget_unused(log, self.initial.iter().map(|&(_, m)| m));
        for (id, info) in self.meanings.iter_mut().enumerate() {
            if engine.prov.meanings.get(id as u32).is_none() {
                *info = None;
            }
        }
        self.kept = engine.prov.meanings.len();
    }

    /// The analysis of a build whose record is `log`, for the document `main`
    /// in `dir`, which read the files in `reads`; `None` once `interrupt` is set.
    pub fn export(
        &mut self,
        engine: &mut Tex,
        log: &ProvenanceLog,
        dir: &Path,
        main: &Path,
        reads: &[FileRead],
        interrupt: &AtomicBool,
    ) -> Option<Analysis> {
        self.forget_dead_meanings(engine, log);
        let files: Vec<PathBuf> = log.files.iter().map(|f| resolve(dir, f)).collect();
        let mut strings = engine.prov.texts.values().to_vec();
        let mut path_string = |name: &str| {
            strings.push(Some(resolve(dir, name).to_string_lossy().into()));
            strings.len() as u32 - 1
        };
        let (mut opened, mut written) = (HashMap::new(), HashMap::new());
        for (i, e) in log.record.entries().enumerate() {
            if i % 4096 == 0 && interrupt.load(Ordering::Relaxed) {
                return None;
            }
            match e {
                Event::Define { name, meaning, .. } => {
                    self.name(engine, CsId(name));
                    self.describe(engine, meaning);
                }
                Event::Restore { name, .. } | Event::Call { name, .. } | Event::Lookup { name, .. } => {
                    self.name(engine, CsId(name));
                }
                Event::Open { path: name, .. } => {
                    opened.entry(name).or_insert_with(|| path_string(engine.prov.text_of(name)));
                }
                Event::Write { file: name, .. } => {
                    let read_back_as = |name: &str| engine.fs.written_name(name);
                    written.entry(name).or_insert_with(|| path_string(&read_back_as(engine.prov.text_of(name))));
                }
                _ => {}
            }
        }
        let mut sources = HashMap::new();
        for r in reads {
            let path = resolve(dir, &r.name);
            if let Some(data) = &r.data
                && path.starts_with(dir)
            {
                let edits = std::iter::successors(engine.fs.edit_of(data), |edit| engine.fs.edit_of(&edit.to));
                let data = edits.last().map_or(data, |edit| &edit.to);
                sources.entry(path).or_insert_with(|| Arc::from(String::from_utf8_lossy(data).as_ref()));
            }
        }
        Some(Analysis {
            generation: 0,
            complete: true,
            main: main.to_path_buf(),
            dir: dir.to_path_buf(),
            files,
            sources,
            record: log.record.clone(),
            names: self.names.clone(),
            names_of: self.names_of.clone(),
            meanings: self.meanings.clone(),
            catcodes: engine.prov.catcodes.values().to_vec(),
            strings,
            opened,
            written,
            initial: self.initial.clone(),
            initial_sites: self.initial_sites.clone(),
            initial_catcodes: self.initial_catcodes.clone(),
            math_classes: Some(Arc::new(std::array::from_fn(|c| class_of_character(engine, c as u32)))),
            typeset: None,
            bibliographies: Vec::new(),
            library: self.library.clone(),
            trials: None,
        })
    }
}

/// The text each item of a page stands for, where it stands for any.
pub type ItemTexts = Arc<[Option<Arc<str>>]>;

/// The pages of a build as the language server sees them: the text and the
/// region that material from a source range made.
pub struct PagesTypeset {
    /// The directory relative span paths resolve against.
    pub dir: PathBuf,
    pub pages: Vec<(Arc<Page>, ItemTexts)>,
    pub spans: SpanTable,
    pub fonts: HashMap<FontId, FontInstance>,
    pub outlines: Arc<HashMap<(FaceId, GlyphId), Arc<Outline>>>,
    extents: OnceLock<Vec<Vec<Extent>>>,
}

/// The first and last position in `file` that items of a page come from, each a
/// line and a byte column.
struct Extent {
    file: FileIndex,
    first: (u32, u32),
    last: (u32, u32),
}

impl GlyphSource for PagesTypeset {
    fn font(&self, id: FontId) -> Option<FontInstance> {
        self.fonts.get(&id).copied()
    }

    fn outline(&self, face: FaceId, glyph: GlyphId) -> Option<&Outline> {
        self.outlines.get(&(face, glyph)).map(|o| &**o)
    }
}

impl PagesTypeset {
    /// The items whose source lies in `file` between `from` and `to`, by page.
    fn items_in<'a>(
        &'a self,
        file: &'a Path,
        from: (u32, u32),
        to: (u32, u32),
    ) -> impl Iterator<Item = (usize, usize)> + 'a {
        let files: Vec<bool> = self.spans.files().iter().map(|f| self.dir.join(f) == file).collect();
        let reaches = |e: &Extent| files[e.file.0 as usize] && e.first <= to && from <= e.last;
        let pages: Vec<usize> =
            self.extents().iter().enumerate().filter(|(_, e)| e.iter().any(reaches)).map(|(p, _)| p).collect();
        pages.into_iter().flat_map(move |p| {
            let files = files.clone();
            self.pages[p].0.items.iter().enumerate().filter_map(move |(i, item)| {
                let span = self.spans.get(item.span?)?;
                let at = (span.line, span.column.unwrap_or(0));
                (from <= at && at <= to && files[span.file.0 as usize]).then_some((p, i))
            })
        })
    }

    /// For each page, what its items' source covers in each file.
    fn extents(&self) -> &[Vec<Extent>] {
        self.extents.get_or_init(|| {
            let of_page = |page: &Page| {
                let mut extents: Vec<Extent> = Vec::new();
                for span in page.items.iter().filter_map(|item| self.spans.get(item.span?)) {
                    let at = (span.line, span.column.unwrap_or(0));
                    match extents.iter_mut().find(|e| e.file == span.file) {
                        Some(e) => (e.first, e.last) = (e.first.min(at), e.last.max(at)),
                        None => extents.push(Extent { file: span.file, first: at, last: at }),
                    }
                }
                extents
            };
            self.pages.iter().map(|(page, _)| of_page(page)).collect()
        })
    }
}

impl Typeset for PagesTypeset {
    fn text_in(&self, file: &Path, from: (u32, u32), to: (u32, u32)) -> Option<String> {
        let mut text = String::new();
        for (p, i) in self.items_in(file, from, to) {
            if let Some(t) = &self.pages[p].1[i] {
                text.push_str(t);
            }
        }
        (!text.is_empty()).then_some(text)
    }

    fn page_of(&self, file: &Path, from: (u32, u32), to: (u32, u32)) -> Option<usize> {
        self.items_in(file, from, to).next().map(|(p, _)| p + 1)
    }

    fn svg_of(&self, file: &Path, from: (u32, u32), to: (u32, u32)) -> Option<String> {
        let found: Vec<(usize, usize)> = self.items_in(file, from, to).collect();
        let page = found.first()?.0;
        let source = &self.pages[page].0;
        let chosen: Vec<usize> = found.iter().filter(|(p, _)| *p == page).map(|&(_, i)| i).collect();
        let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        let mut extend = |a: i64, b: i64, c: i64, d: i64| {
            x0 = x0.min(a);
            y0 = y0.min(b);
            x1 = x1.max(c);
            y1 = y1.max(d);
        };
        for &i in &chosen {
            match source.items[i].kind {
                ItemKind::Glyph { font, x, y, .. } => {
                    let size = self.fonts.get(&font).map_or(655_360, |f| f.size) as i64;
                    extend(x as i64, y as i64 - size, x as i64 + size, y as i64 + size * 3 / 10);
                }
                ItemKind::Rule { x, y, width, height }
                | ItemKind::Placeholder { x, y, width, height }
                | ItemKind::Image { x, y, width, height, .. } => {
                    extend(x as i64, y as i64, (x + width) as i64, (y + height) as i64)
                }
                ItemKind::Path { x, y, .. } | ItemKind::Group { x, y, .. } => {
                    extend(x as i64, y as i64, x as i64, y as i64)
                }
            }
        }
        if x0 > x1 {
            return None;
        }
        let mut cropped = (**source).clone();
        cropped.background = None;
        cropped.items = chosen.iter().map(|&i| source.items[i]).collect();
        let svg = fastex_render::render_svg(&cropped, self);
        let margin = 2.0 * SP_PER_BP;
        let bp = |v: i64| v as f64 / SP_PER_BP;
        let (left, top) = (bp(x0) - bp(margin as i64), bp(y0) - bp(margin as i64));
        let (w, h) = (bp(x1 - x0) + 2.0 * bp(margin as i64), bp(y1 - y0) + 2.0 * bp(margin as i64));
        let header_end = svg.find('>')?;
        let header = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{:.3}pt\" height=\"{:.3}pt\" viewBox=\"{left:.3} {top:.3} {w:.3} {h:.3}\">",
            w * 1.5,
            h * 1.5
        );
        let body = svg[header_end + 1..].replacen("<rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>", "", 1);
        let background =
            format!("<rect x=\"{left:.3}\" y=\"{top:.3}\" width=\"{w:.3}\" height=\"{h:.3}\" fill=\"#fff\"/>");
        Some(format!("{header}{background}{body}"))
    }
}

/// The fonts a page uses.
type PageFonts = Arc<Vec<(FontId, FontInstance)>>;

/// The item texts and fonts of the pages seen in the last build, by content
/// hash, and the outlines of their glyphs, so that a build after an edit
/// reads the font store only for its new pages.
#[derive(Default)]
pub struct TypesetCache {
    pages: HashMap<u64, (ItemTexts, PageFonts)>,
    texts: HashMap<(FaceId, GlyphId), Option<Arc<str>>>,
    outlines: Arc<HashMap<(FaceId, GlyphId), Arc<Outline>>>,
}

impl TypesetCache {
    /// The pages as the language server sees them; `None` once `interrupt` is set.
    pub fn view(
        &mut self,
        dir: PathBuf,
        pages: &[Arc<Page>],
        spans: SpanTable,
        store: &FontStore,
        interrupt: &AtomicBool,
    ) -> Option<PagesTypeset> {
        let mut fonts = HashMap::new();
        let mut seen = HashMap::new();
        let mut entries = Vec::with_capacity(pages.len());
        for page in pages {
            if interrupt.load(Ordering::Relaxed) {
                return None;
            }
            let hash = page.content_hash();
            let known = self.pages.get(&hash).or_else(|| seen.get(&hash)).cloned();
            let (texts, page_fonts) = match known {
                Some(known) => known,
                None => {
                    let mut page_fonts = Vec::new();
                    let mut texts = Vec::with_capacity(page.items.len());
                    for item in &page.items {
                        let ItemKind::Glyph { font, glyph, .. } = item.kind else {
                            texts.push(None);
                            continue;
                        };
                        let Some(instance) = store.font(font) else {
                            texts.push(None);
                            continue;
                        };
                        if !page_fonts.iter().any(|&(f, _)| f == font) {
                            page_fonts.push((font, instance));
                        }
                        if !self.outlines.contains_key(&(instance.face, glyph)) {
                            let outline = Arc::new(store.outline(instance.face, glyph).cloned().unwrap_or_default());
                            Arc::make_mut(&mut self.outlines).insert((instance.face, glyph), outline);
                        }
                        let text = self.texts.entry((instance.face, glyph));
                        let read = || store.glyph_text(instance.face, glyph).map(|t| Arc::from(t.as_ref()));
                        texts.push(text.or_insert_with(read).clone());
                    }
                    (ItemTexts::from(texts), Arc::new(page_fonts))
                }
            };
            fonts.extend(page_fonts.iter().copied());
            entries.push((page.clone(), texts.clone()));
            seen.insert(hash, (texts, page_fonts));
        }
        self.pages = seen;
        let outlines = self.outlines.clone();
        Some(PagesTypeset { dir, pages: entries, spans, fonts, outlines, extents: OnceLock::new() })
    }
}

#[cfg(test)]
mod tests {
    use fastex_core::input::FileSystem;
    use fastex_core::spans::SourcePos;
    use fastex_core::token::{MacroFlags, Token};

    use super::*;

    #[test]
    fn meanings_no_longer_in_a_record_are_forgotten() {
        let mut engine = Tex::new(FileSystem::new(std::env::temp_dir()));
        let name = engine.cs.multi("name").0;
        let define = |engine: &mut Tex, n: u32| {
            let mac = Macro::new(vec![Token::char(Cmd::OTHER_CHAR, 0x4e00 + n)], 0, MacroFlags(0));
            let meaning = engine.prov.meaning(RecordedMeaning { meaning: Meaning::new_macro(mac), text: None });
            engine.prov.record.push(Event::Define {
                name,
                site: SourcePos::default(),
                level: 1,
                meaning,
                implicit: false,
            });
            meaning
        };
        let export = |exporter: &mut Exporter, engine: &mut Tex, log: &ProvenanceLog| {
            let here = Path::new("/");
            exporter.export(engine, log, here, here, &[], &AtomicBool::new(false)).unwrap()
        };
        let mut exporter = Exporter::default();
        let first = define(&mut engine, 0);
        exporter.initial = vec![(0, first)];
        engine.prov.record.truncate(0);
        let in_log = define(&mut engine, 1);
        let mut log = engine.provenance_log();
        engine.prov.record.truncate(0);
        let in_engine = define(&mut engine, 2);
        for n in 3..500 {
            define(&mut engine, n);
        }
        engine.prov.record.truncate(1);
        export(&mut exporter, &mut engine, &log);
        assert_eq!(engine.prov.meanings.len(), 500, "too few to look for dead ones");

        for n in 500..2000 {
            define(&mut engine, n);
        }
        engine.prov.record.truncate(1);
        log.record.push(Event::Restore { name, retained: false });
        let analysis = export(&mut exporter, &mut engine, &log);
        assert_eq!(engine.prov.meanings.len(), 3, "the initial one, the log's and the engine's");
        for kept in [first, in_log, in_engine] {
            assert!(engine.prov.meanings.get(kept).is_some());
        }
        assert!(analysis.meanings[in_log as usize].is_some());

        let new = define(&mut engine, 5000);
        assert!(new < 5, "the numbers of forgotten meanings are given out again");
        let log = engine.provenance_log();
        let analysis = export(&mut exporter, &mut engine, &log);
        assert!(analysis.meaning(new).text.ends_with(char::from_u32(0x4e00 + 5000).unwrap()));
    }
}
