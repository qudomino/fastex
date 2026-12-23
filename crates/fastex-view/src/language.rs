//! Turns the engine's provenance record into the language server's
//! [`Analysis`], on the engine thread, after a build's pages are published.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use fastex_core::cmd::Cmd;
use fastex_core::cs::CsName;
use fastex_core::engine::Engine as Tex;
use fastex_core::input::FileRead;
use fastex_core::provenance::{self as prov, ProvenanceLog, RecordedMeaning};
use fastex_core::spans::SourcePos;
use fastex_core::state::Meaning;
use fastex_core::token::{CsId, Macro};
use fastex_display::runs::GlyphText;
use fastex_display::spans::{FileIndex, SpanTable};
use fastex_display::{FaceId, FontId, FontInstance, GlyphId, GlyphSource, ItemKind, Outline, Page, SP_PER_BP};
use fastex_font::FontStore;
use fastex_kpse::{self as kpse, Kpse};
use fastex_lsp::analysis::{
    Analysis, Event, Library, MeaningId, MeaningInfo, MeaningKind, MessageKind, NameId, NamePattern, OpenKind, Params,
    Pos, Typeset,
};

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
    for e in &log.events {
        if let prov::Event::Define { cs, site, implicit: false, .. } = *e
            && let Some(name) = name_of(engine, cs)
            && let Some(file) = log.file_name(site.file)
        {
            sites.insert(name, (resolve(dir, file), site.line, site.column));
        }
    }
    sites
}

pub(crate) fn name_of(engine: &Tex, cs: CsId) -> Option<Arc<str>> {
    match engine.cs.name(cs) {
        CsName::Active(c) => Some(format!("\0{}", char::from_u32(*c)?).into()),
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

fn params_of(mac: &Macro, text: &str) -> Params {
    let body = mac.body_start as usize;
    let toks = &mac.toks[..body.min(mac.toks.len())];
    let mut undelimited = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        if !t.is_cs() && t.cmd() == Cmd::MATCH {
            let next = toks.get(i + 1);
            undelimited.push(next.is_none_or(|n| !n.is_cs() && (n.cmd() == Cmd::MATCH || n.cmd() == Cmd::END_MATCH)));
        }
    }
    let after = text.find("macro:").map_or(0, |i| i + "macro:".len());
    let params = text[after..].split("->").next().unwrap_or_default().to_string();
    Params { text: params, undelimited }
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

/// The names and meanings seen so far, kept across builds so that a build only
/// renders the meanings that are new.
#[derive(Default)]
pub struct Exporter {
    names: Vec<Arc<str>>,
    by_cs: Vec<u32>,
    meanings: Vec<Arc<MeaningInfo>>,
    /// How many meanings were left after the last [`Exporter::forget_dead_meanings`].
    kept: usize,
    macros: HashMap<usize, (Rc<Macro>, MeaningId)>,
    simple: HashMap<(u8, u32), MeaningId>,
    texts: HashMap<Rc<str>, MeaningId>,
    initial: Vec<(NameId, MeaningId)>,
    initial_catcodes: Option<Arc<[u8; 256]>>,
    initial_sites: HashMap<NameId, (PathBuf, u32, u32)>,
    library: Option<Arc<dyn Library>>,
}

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
            let m = x.meaning(engine, &RecordedMeaning { meaning, text: None });
            x.initial.push((name, m));
            if let Some(site) = sites.get(&x.names[name as usize]) {
                x.initial_sites.insert(name, site.clone());
            }
        }
        let mut table = [0u8; 256];
        for (c, t) in table.iter_mut().enumerate() {
            *t = engine.st.eqtb.cat.get(c as u32) as u8;
        }
        x.initial_catcodes = Some(Arc::new(table));
        x
    }

    fn name(&mut self, engine: &Tex, cs: CsId) -> Option<NameId> {
        let i = cs.0 as usize;
        if i >= self.by_cs.len() {
            self.by_cs.resize(i + 1, 0);
        }
        if self.by_cs[i] == 0 {
            let name = name_of(engine, cs)?;
            self.names.push(name);
            self.by_cs[i] = self.names.len() as u32;
        }
        Some(self.by_cs[i] - 1)
    }

    fn meaning(&mut self, engine: &mut Tex, m: &RecordedMeaning) -> MeaningId {
        if let Some(text) = &m.text {
            if let Some(&id) = self.texts.get(text) {
                return id;
            }
            let id = self.push(engine, m);
            self.texts.insert(text.clone(), id);
            return id;
        }
        match &m.meaning {
            Meaning::Macro(mac) => {
                let key = Rc::as_ptr(mac.rc()) as usize;
                if let Some((_, id)) = self.macros.get(&key) {
                    return *id;
                }
                let id = self.push(engine, m);
                self.macros.insert(key, (mac.rc().clone(), id));
                id
            }
            Meaning::Simple(cmd, chr) => {
                if let Some(&id) = self.simple.get(&(cmd.0, *chr)) {
                    return id;
                }
                let id = self.push(engine, m);
                self.simple.insert((cmd.0, *chr), id);
                id
            }
        }
    }

    /// Whether `cs` has the meaning now that an analysis gave as `wanted`.
    pub(crate) fn has_meaning(&mut self, engine: &mut Tex, cs: CsId, wanted: &Arc<MeaningInfo>) -> bool {
        let meaning = engine.meaning(cs).clone();
        let id = self.meaning(engine, &RecordedMeaning { meaning, text: None });
        let now = &self.meanings[id as usize];
        Arc::ptr_eq(now, wanted) || now.kind == wanted.kind && now.text == wanted.text && now.refs == wanted.refs
    }

    fn push(&mut self, engine: &mut Tex, m: &RecordedMeaning) -> MeaningId {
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
            Meaning::Macro(mac) => Some(params_of(mac, &text)),
            _ => None,
        };
        let (refs, csname_patterns) = match &m.meaning {
            Meaning::Macro(mac) => self.body_names(engine, mac),
            _ => (Vec::new(), Vec::new()),
        };
        let math_only = !matches!(m.meaning, Meaning::Macro(_)) && MATH_ONLY.contains(&cmd);
        let text = text.into();
        let info = MeaningInfo { text, kind, math_only, params, register, refs, csname_patterns };
        self.meanings.push(Arc::new(info));
        (self.meanings.len() - 1) as MeaningId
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

    /// Drops the meanings of macros that neither the engine nor its record holds
    /// any more, once they may be half of all: every build makes new macros.
    fn forget_dead_meanings(&mut self) {
        if self.meanings.len() < 2 * self.kept + 1000 {
            return;
        }
        self.macros.retain(|_, (mac, _)| Rc::strong_count(mac) > 1);
        let mut kept: Vec<Arc<MeaningInfo>> = Vec::new();
        let mut moved: HashMap<MeaningId, MeaningId> = HashMap::new();
        let ids = self.macros.values_mut().map(|(_, id)| id);
        let ids = ids.chain(self.simple.values_mut()).chain(self.texts.values_mut());
        for id in ids.chain(self.initial.iter_mut().map(|(_, id)| id)) {
            *id = *moved.entry(*id).or_insert_with(|| {
                kept.push(self.meanings[*id as usize].clone());
                (kept.len() - 1) as MeaningId
            });
        }
        self.kept = kept.len();
        self.meanings = kept;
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
        self.forget_dead_meanings();
        let files: Vec<PathBuf> = log.files.iter().map(|f| resolve(dir, f)).collect();
        let mut strings: Vec<Arc<str>> = Vec::with_capacity(log.texts.len());
        for t in &log.texts {
            strings.push(Arc::from(&**t));
        }
        let pos = |p: SourcePos| Pos { file: p.file, line: p.line, column: p.column };
        let mut events = Vec::with_capacity(log.events.len());
        for (i, e) in log.events.iter().enumerate() {
            if i % 4096 == 0 && interrupt.load(Ordering::Relaxed) {
                return None;
            }
            let converted = match *e {
                prov::Event::Define { cs, site, level, meaning, implicit } => {
                    let Some(name) = self.name(engine, cs) else { continue };
                    let meaning = self.meaning(engine, &log.meanings[meaning as usize]);
                    Event::Define { name, site: pos(site), level, meaning, implicit }
                }
                prov::Event::Restore { cs, retained } => {
                    let Some(name) = self.name(engine, cs) else { continue };
                    Event::Restore { name, retained }
                }
                prov::Event::Catcodes { at, table } => Event::Catcodes { at: pos(at), table },
                prov::Event::Line { file, line } => Event::Line { file, line },
                prov::Event::Call { cs, site, math } => {
                    let Some(name) = self.name(engine, cs) else { continue };
                    Event::Call { name, site: pos(site), math }
                }
                prov::Event::Lookup { cs, site, end, defined } => {
                    let Some(name) = self.name(engine, cs) else { continue };
                    Event::Lookup { name, site: pos(site), end: pos(end), defined }
                }
                prov::Event::Open { name, kind, site, end } => {
                    let kind = match kind {
                        prov::OpenKind::Input => OpenKind::Input,
                        prov::OpenKind::Read => OpenKind::Read,
                        prov::OpenKind::Image => OpenKind::Image,
                    };
                    let path = resolve(dir, log.text(name));
                    strings.push(path.to_string_lossy().into());
                    Event::Open { path: strings.len() as u32 - 1, kind, site: pos(site), end: pos(end) }
                }
                prov::Event::Write { file, hash, site } => {
                    let path = resolve(dir, &engine.fs.written_name(log.text(file)));
                    strings.push(path.to_string_lossy().into());
                    Event::Write { file: strings.len() as u32 - 1, hash, site: pos(site) }
                }
                prov::Event::Message { kind, text, site, end, stack } => {
                    let kind = match kind {
                        prov::MessageKind::Error => MessageKind::Error,
                        prov::MessageKind::Overfull => MessageKind::Overfull,
                        prov::MessageKind::Underfull => MessageKind::Underfull,
                        prov::MessageKind::Terminal => MessageKind::Terminal,
                        prov::MessageKind::Unsupported => MessageKind::Unsupported,
                        prov::MessageKind::LogOnly => continue,
                    };
                    Event::Message { kind, text, site: pos(site), end: pos(end), stack }
                }
                prov::Event::Math { at, entering } => Event::Math { at: pos(at), entering },
                prov::Event::Count { register, value, level, site, end } => {
                    Event::Count { register, value, level, site: pos(site), end: pos(end) }
                }
                prov::Event::Group { open, level, site, at } => {
                    Event::Group { open, level, site: pos(site), at: pos(at) }
                }
                prov::Event::Outline { count, title, site } => Event::Outline { count, title, site: pos(site) },
            };
            events.push(converted);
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
            names: self.names.clone(),
            meanings: self.meanings.clone(),
            events,
            catcodes: log.catcodes.iter().map(|t| Arc::new(**t)).collect(),
            strings,
            stacks: log.stacks.iter().map(|s| s.iter().map(|&p| pos(p)).collect::<Vec<_>>().into()).collect(),
            initial: self.initial.clone(),
            initial_sites: self.initial_sites.clone(),
            initial_catcodes: self.initial_catcodes.clone(),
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
                        texts.push(store.glyph_text(instance.face, glyph).map(|t| Arc::from(t.as_ref())));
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
    use fastex_core::token::MacroFlags;

    use super::*;

    #[test]
    fn meanings_of_macros_no_longer_defined_are_forgotten() {
        let mut exporter = Exporter::default();
        let mut defined = Vec::new();
        for n in 0..5000u32 {
            let mac = Rc::new(Macro::new(Vec::new(), 0, MacroFlags(0)));
            let info = MeaningInfo {
                text: n.to_string().into(),
                kind: MeaningKind::Macro,
                math_only: false,
                params: None,
                register: None,
                refs: Vec::new(),
                csname_patterns: Vec::new(),
            };
            exporter.meanings.push(Arc::new(info));
            exporter.macros.insert(Rc::as_ptr(&mac) as usize, (mac.clone(), n));
            if n % 100 == 0 {
                defined.push((n, mac));
            }
        }
        exporter.initial = vec![(0, 7)];
        exporter.forget_dead_meanings();
        assert_eq!(exporter.meanings.len(), defined.len() + 1);
        for (n, mac) in &defined {
            let (_, id) = exporter.macros[&(Rc::as_ptr(mac) as usize)];
            assert_eq!(&*exporter.meanings[id as usize].text, n.to_string());
        }
        assert_eq!(&*exporter.meanings[exporter.initial[0].1 as usize].text, "7");
    }
}
