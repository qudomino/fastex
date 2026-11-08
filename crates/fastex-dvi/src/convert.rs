//! DVI to display list, with recursive virtual font expansion.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use fastex_display::{
    Color, ColorIndex, Document, FontId, GlyphId, Item, ItemKind, Page, SP_PER_INCH, Sp, SpanId,
};
use fastex_font::{FontStore, Tfm, scale_fix_word};

use crate::color::{ColorSpecial, NamedColors, parse_color_special};
use crate::ops::{Dvi, DviError, Op, Reader};
use crate::vf::VirtualFont;

const MAX_VF_DEPTH: usize = 8;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub pages: usize,
    pub glyphs: usize,
    pub rules: usize,
    pub placeholders: usize,
    pub missing_glyphs: usize,
    pub color_specials: usize,
    pub ignored_specials: BTreeMap<String, usize>,
}

pub struct Conversion {
    pub document: Document,
    pub stats: Stats,
    pub warnings: Vec<String>,
}

enum Font {
    Native {
        tfm: Arc<Tfm>,
        size: i32,
        outline: Option<(FontId, Arc<[Option<GlyphId>; 256]>)>,
    },
    Virtual {
        tfm: Arc<Tfm>,
        size: i32,
        vf: Arc<VirtualFont>,
        locals: Vec<(u32, Rc<Font>)>,
    },
    Missing {
        size: i32,
    },
}

impl Font {
    fn tfm(&self) -> Option<&Tfm> {
        match self {
            Font::Native { tfm, .. } | Font::Virtual { tfm, .. } => Some(tfm),
            Font::Missing { .. } => None,
        }
    }

    fn size(&self) -> i32 {
        match self {
            Font::Native { size, .. } | Font::Virtual { size, .. } | Font::Missing { size } => {
                *size
            }
        }
    }

    fn width(&self, code: u32) -> i32 {
        match self {
            Font::Virtual { vf, size, tfm, .. } if !tfm.has_char(code) => vf
                .chars
                .get(&code)
                .map_or(0, |c| scale_fix_word(c.tfm_width, *size)),
            _ => self
                .tfm()
                .and_then(|t| t.scaled_width(code, self.size()))
                .unwrap_or(0),
        }
    }
}

/// Converts DVI to display lists. Keep one alive across rebuilds: it caches parsed
/// virtual fonts, and the [`FontStore`] it is used with keeps font ids stable.
pub struct Converter {
    vfs: HashMap<String, Option<Arc<VirtualFont>>>,
    named_colors: NamedColors,
    pub default_page_size: (Sp, Sp),
}

impl Default for Converter {
    fn default() -> Self {
        Converter::new()
    }
}

#[derive(Clone, Copy, Default)]
struct Registers {
    h: i32,
    v: i32,
    w: i32,
    x: i32,
    y: i32,
    z: i32,
}

struct Run<'s> {
    store: &'s mut FontStore,
    stats: Stats,
    warnings: Vec<String>,
    color_stack: Vec<Color>,
    page_size: (Sp, Sp),
    unit: Option<f64>,
    resolved: HashMap<(String, i32), Rc<Font>>,
}

impl Converter {
    pub fn new() -> Converter {
        let mm = |v: f64| (v / 25.4 * SP_PER_INCH).round() as Sp;
        Converter {
            vfs: HashMap::new(),
            named_colors: NamedColors::default(),
            default_page_size: (mm(210.0), mm(297.0)),
        }
    }

    fn virtual_font(
        &mut self,
        store: &mut FontStore,
        name: &str,
        warnings: &mut Vec<String>,
    ) -> Option<Arc<VirtualFont>> {
        if let Some(cached) = self.vfs.get(name) {
            return cached.clone();
        }
        let parsed = store
            .virtual_font(name)
            .and_then(|bytes| match VirtualFont::parse(&bytes) {
                Ok(vf) => Some(Arc::new(vf)),
                Err(error) => {
                    warnings.push(format!("ignoring virtual font {name}.vf: {error}"));
                    None
                }
            });
        self.vfs.insert(name.to_string(), parsed.clone());
        parsed
    }

    /// Starts converting a DVI stream page by page; `num`, `den` and `mag` are the
    /// preamble's.
    pub fn stream(&self, num: u32, den: u32, mag: u32) -> PageStream {
        let standard = num == 25_400_000 && den == 473_628_672 && mag == 1000;
        let unit = (!standard)
            .then(|| num as f64 / den as f64 * mag as f64 / 1000.0 * 473_628_672.0 / 25_400_000.0);
        PageStream {
            stats: Stats::default(),
            warnings: Vec::new(),
            color_stack: Vec::new(),
            page_size: self.default_page_size,
            unit,
            resolved: HashMap::new(),
            fonts: HashMap::new(),
        }
    }

    /// The items one character of the TeX font `name` at `size` draws, expanding
    /// virtual fonts, with positions relative to the character's origin.
    pub fn char_items(
        &mut self,
        stream: &mut PageStream,
        store: &mut FontStore,
        name: &str,
        size: i32,
        code: u32,
    ) -> Vec<Item> {
        let mut run = Run {
            store,
            stats: std::mem::take(&mut stream.stats),
            warnings: std::mem::take(&mut stream.warnings),
            color_stack: Vec::new(),
            page_size: stream.page_size,
            unit: None,
            resolved: std::mem::take(&mut stream.resolved),
        };
        let font = run.resolve(self, name, size, 0);
        let mut page = Page::new(0, 0);
        let origin = -Run::origin();
        let regs = Registers {
            h: origin,
            v: origin,
            ..Registers::default()
        };
        let _ = run.set_char(self, &mut page, &font, code, &regs, 0);
        stream.stats = run.stats;
        stream.warnings = run.warnings;
        stream.resolved = run.resolved;
        page.items
    }

    /// Converts one page: `content` is everything between its `bop` parameters
    /// and its `eop`.
    pub fn convert_page(
        &mut self,
        stream: &mut PageStream,
        store: &mut FontStore,
        content: &[u8],
    ) -> Result<Page, DviError> {
        self.convert_page_with_spans(stream, store, content, &[])
    }

    /// Converts one page as [`Converter::convert_page`] does, and gives every
    /// item drawn by a command at or after byte `offset` of `content` the span
    /// of the last `(offset, span)` pair before it; `spans` is sorted by offset.
    pub fn convert_page_with_spans(
        &mut self,
        stream: &mut PageStream,
        store: &mut FontStore,
        content: &[u8],
        spans: &[(usize, Option<SpanId>)],
    ) -> Result<Page, DviError> {
        let mut run = Run {
            store,
            stats: std::mem::take(&mut stream.stats),
            warnings: std::mem::take(&mut stream.warnings),
            color_stack: std::mem::take(&mut stream.color_stack),
            page_size: stream.page_size,
            unit: stream.unit,
            resolved: std::mem::take(&mut stream.resolved),
        };
        let page = run.page(self, &mut stream.fonts, content, 0, spans);
        stream.stats = run.stats;
        stream.warnings = run.warnings;
        stream.color_stack = run.color_stack;
        stream.page_size = run.page_size;
        stream.resolved = run.resolved;
        page
    }

    pub fn convert(&mut self, data: &[u8], store: &mut FontStore) -> Result<Conversion, DviError> {
        let dvi = Dvi::parse(data)?;
        let mut stream = self.stream(dvi.num, dvi.den, dvi.mag);
        let mut document = Document::default();
        for range in &dvi.pages {
            let mut run = Run {
                store,
                stats: std::mem::take(&mut stream.stats),
                warnings: std::mem::take(&mut stream.warnings),
                color_stack: std::mem::take(&mut stream.color_stack),
                page_size: stream.page_size,
                unit: stream.unit,
                resolved: std::mem::take(&mut stream.resolved),
            };
            let page = run.page(self, &mut stream.fonts, &dvi.data[..range.end], range.start, &[]);
            stream.stats = run.stats;
            stream.warnings = run.warnings;
            stream.color_stack = run.color_stack;
            stream.page_size = run.page_size;
            stream.resolved = run.resolved;
            document.pages.push(page?);
        }
        let mut warnings = stream.warnings;
        warnings.append(&mut store.warnings);
        Ok(Conversion {
            document,
            stats: stream.stats,
            warnings,
        })
    }
}

/// The state that carries from one page of a DVI stream to the next: defined
/// fonts, the colour stack and the paper size.
#[derive(Clone)]
pub struct PageStream {
    stats: Stats,
    warnings: Vec<String>,
    color_stack: Vec<Color>,
    page_size: (Sp, Sp),
    unit: Option<f64>,
    resolved: HashMap<(String, i32), Rc<Font>>,
    fonts: HashMap<u32, Rc<Font>>,
}

impl PageStream {
    pub fn carried_state(&self) -> String {
        format!("{:?} {:?} {:?}", self.color_stack, self.page_size, self.unit)
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

impl Run<'_> {
    fn page(
        &mut self,
        converter: &mut Converter,
        fonts: &mut HashMap<u32, Rc<Font>>,
        data: &[u8],
        start: usize,
        spans: &[(usize, Option<SpanId>)],
    ) -> Result<Page, DviError> {
        let mut reader = Reader::new(data);
        reader.pos = start;
        let mut page = Page::new(self.page_size.0, self.page_size.1);
        let mut regs = Registers::default();
        let mut stack: Vec<Registers> = Vec::new();
        let mut current: Option<Rc<Font>> = None;
        let mut next_span = 0;
        let mut span = None;
        while !reader.at_end() {
            let at = reader.pos;
            while let Some(&(offset, s)) = spans.get(next_span)
                && offset <= at
            {
                span = s;
                next_span += 1;
            }
            let first_item = page.items.len();
            let op = reader.next_op()?;
            match op {
                Op::FontDef(def) => {
                    let font = self.resolve(converter, &def.name, def.scale, 0);
                    fonts.insert(def.number, font);
                }
                Op::Font(n) => {
                    current = fonts.get(&n).cloned();
                    if current.is_none() {
                        self.warnings
                            .push(format!("font {n} selected at byte {at} before being defined"));
                    }
                }
                Op::Push => stack.push(regs),
                Op::Pop => regs = stack.pop().ok_or(DviError::StackUnderflow(at))?,
                Op::Special(bytes) => self.special(converter, &mut page, bytes, &regs),
                op => self.motion_or_draw(converter, &mut page, op, &mut regs, current.as_deref(), 0)?,
            }
            if span.is_some() {
                for item in &mut page.items[first_item..] {
                    item.span = span;
                }
            }
        }
        self.stats.pages += 1;
        Ok(page)
    }

    fn to_sp(&self, dvi_units: i32) -> Sp {
        match self.unit {
            None => dvi_units,
            Some(factor) => (dvi_units as f64 * factor).round() as Sp,
        }
    }

    fn origin() -> Sp {
        SP_PER_INCH.round() as Sp
    }

    fn current_color(&self, page: &mut Page) -> ColorIndex {
        match self.color_stack.last() {
            None => ColorIndex(0),
            Some(&c) => page.intern_color(c),
        }
    }

    fn resolve(
        &mut self,
        converter: &mut Converter,
        name: &str,
        size: i32,
        depth: usize,
    ) -> Rc<Font> {
        if let Some(font) = self.resolved.get(&(name.to_string(), size)) {
            return font.clone();
        }
        let font = Rc::new(self.resolve_uncached(converter, name, size, depth));
        self.resolved.insert((name.to_string(), size), font.clone());
        font
    }

    fn resolve_uncached(
        &mut self,
        converter: &mut Converter,
        name: &str,
        size: i32,
        depth: usize,
    ) -> Font {
        let tfm = self.store.tfm(name);
        let vf = if depth < MAX_VF_DEPTH {
            converter.virtual_font(self.store, name, &mut self.warnings)
        } else {
            self.warnings.push(format!(
                "virtual fonts nested deeper than {MAX_VF_DEPTH} at {name}"
            ));
            None
        };
        match (tfm, vf) {
            (Some(tfm), Some(vf)) => {
                let locals = vf
                    .fonts
                    .iter()
                    .map(|def| {
                        let local_size = scale_fix_word(def.scale, size);
                        (
                            def.number,
                            self.resolve(converter, &def.name, local_size, depth + 1),
                        )
                    })
                    .collect();
                Font::Virtual {
                    tfm,
                    size,
                    vf,
                    locals,
                }
            }
            (Some(tfm), None) => {
                let outline = self.store.native(name).map(|native| {
                    let id = self.store.instance(native.face, self.to_sp(size));
                    (id, native.glyphs)
                });
                Font::Native { tfm, size, outline }
            }
            (None, _) => Font::Missing { size },
        }
    }

    fn special(
        &mut self,
        converter: &mut Converter,
        page: &mut Page,
        bytes: &[u8],
        regs: &Registers,
    ) {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim();
        if let Some(arguments) = text.strip_prefix("PSfile=") {
            match parse_psfile(arguments) {
                Some((width, height)) => {
                    let (x, bottom) = (
                        self.to_sp(regs.h) + Self::origin(),
                        self.to_sp(regs.v) + Self::origin(),
                    );
                    let color = self.current_color(page);
                    self.stats.placeholders += 1;
                    page.items.push(Item::new(
                        ItemKind::Placeholder {
                            x,
                            y: bottom - height,
                            width,
                            height,
                        },
                        color,
                    ));
                }
                None => self.warnings.push(format!("cannot parse special `{text}`")),
            }
            *self
                .stats
                .ignored_specials
                .entry("PSfile".to_string())
                .or_default() += 1;
            return;
        }
        if let Some(size) = text.strip_prefix("papersize=") {
            match parse_papersize(size) {
                Some(dims) => {
                    self.page_size = dims;
                    page.width = dims.0;
                    page.height = dims.1;
                }
                None => self.warnings.push(format!("cannot parse special `{text}`")),
            }
            return;
        }
        match parse_color_special(text, &mut converter.named_colors) {
            Some(Ok(special)) => {
                self.stats.color_specials += 1;
                match special {
                    ColorSpecial::Push(c) => self.color_stack.push(c),
                    ColorSpecial::Pop => {
                        if self.color_stack.pop().is_none() {
                            self.warnings
                                .push("color pop with an empty colour stack".to_string());
                        }
                    }
                    ColorSpecial::Set(c) => {
                        self.color_stack.clear();
                        self.color_stack.push(c);
                    }
                    ColorSpecial::Background(c) => page.background = Some(c),
                }
            }
            Some(Err(message)) => {
                self.warnings.push(format!("special `{text}`: {message}"));
            }
            None => {
                let key: String = text
                    .split(|c: char| c.is_whitespace() || c == ':' || c == '=')
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(40)
                    .collect();
                *self.stats.ignored_specials.entry(key).or_default() += 1;
            }
        }
    }

    fn set_char(
        &mut self,
        converter: &mut Converter,
        page: &mut Page,
        font: &Font,
        code: u32,
        regs: &Registers,
        depth: usize,
    ) -> Result<(), DviError> {
        match font {
            Font::Native { tfm, size, outline } => {
                let glyph = outline
                    .as_ref()
                    .and_then(|(id, glyphs)| Some((*id, (*glyphs.get(code as usize)?)?)));
                let (x, y) = (
                    self.to_sp(regs.h) + Self::origin(),
                    self.to_sp(regs.v) + Self::origin(),
                );
                let color = self.current_color(page);
                match glyph {
                    Some((font, glyph)) => {
                        self.stats.glyphs += 1;
                        page.items.push(Item::new(
                            ItemKind::Glyph { font, glyph, x, y },
                            color,
                        ));
                    }
                    None if outline.is_some() => {
                        if tfm.has_char(code) {
                            self.stats.missing_glyphs += 1;
                        }
                    }
                    None => {
                        if let Some(m) = tfm.scaled_metrics(code, *size) {
                            self.stats.placeholders += 1;
                            let (h, d) = (self.to_sp(m.height), self.to_sp(m.depth));
                            page.items.push(Item::new(
                                ItemKind::Placeholder {
                                    x,
                                    y: y - h,
                                    width: self.to_sp(m.width),
                                    height: h + d,
                                },
                                color,
                            ));
                        }
                    }
                }
            }
            Font::Virtual {
                vf, size, locals, ..
            } => {
                let Some(ch) = vf.chars.get(&code) else {
                    self.stats.missing_glyphs += 1;
                    return Ok(());
                };
                let mut inner = Registers {
                    h: regs.h,
                    v: regs.v,
                    ..Registers::default()
                };
                let mut stack = Vec::new();
                let mut current = locals.first().map(|(_, f)| f.clone());
                let mut reader = Reader::new(&ch.packet);
                while !reader.at_end() {
                    let at = reader.pos;
                    let op = reader.next_op()?;
                    let scale = |v: i32| scale_fix_word(v, *size);
                    let op = match op {
                        Op::SetRule { height, width } => Op::SetRule {
                            height: scale(height),
                            width: scale(width),
                        },
                        Op::PutRule { height, width } => Op::PutRule {
                            height: scale(height),
                            width: scale(width),
                        },
                        Op::Right(d) => Op::Right(scale(d)),
                        Op::Down(d) => Op::Down(scale(d)),
                        Op::W(d) => Op::W(d.map(scale)),
                        Op::X(d) => Op::X(d.map(scale)),
                        Op::Y(d) => Op::Y(d.map(scale)),
                        Op::Z(d) => Op::Z(d.map(scale)),
                        other => other,
                    };
                    match op {
                        Op::Font(n) => {
                            current = locals
                                .iter()
                                .find(|(num, _)| *num == n)
                                .map(|(_, f)| f.clone());
                            if current.is_none() {
                                self.warnings.push(format!(
                                    "virtual font packet selects undefined local font {n}"
                                ));
                            }
                        }
                        Op::Push => stack.push(inner),
                        Op::Pop => inner = stack.pop().ok_or(DviError::StackUnderflow(at))?,
                        Op::Special(bytes) => self.special(converter, page, bytes, &inner),
                        Op::FontDef(_)
                        | Op::Bop { .. }
                        | Op::Eop
                        | Op::Pre { .. }
                        | Op::Post
                        | Op::PostPost => {
                            return Err(DviError::Misplaced {
                                opcode: 0,
                                pos: at,
                                context: "inside a virtual font packet",
                            });
                        }
                        op => self.motion_or_draw(
                            converter,
                            page,
                            op,
                            &mut inner,
                            current.as_deref(),
                            depth + 1,
                        )?,
                    }
                }
            }
            Font::Missing { .. } => {}
        }
        Ok(())
    }

    fn rule(&mut self, page: &mut Page, regs: &Registers, height: i32, width: i32) {
        if height <= 0 || width <= 0 {
            return;
        }
        let color = self.current_color(page);
        let (h, w) = (self.to_sp(height), self.to_sp(width));
        let x = self.to_sp(regs.h) + Self::origin();
        let bottom = self.to_sp(regs.v) + Self::origin();
        self.stats.rules += 1;
        page.items.push(Item::new(
            ItemKind::Rule {
                x,
                y: bottom - h,
                width: w,
                height: h,
            },
            color,
        ));
    }

    fn motion_or_draw(
        &mut self,
        converter: &mut Converter,
        page: &mut Page,
        op: Op,
        regs: &mut Registers,
        font: Option<&Font>,
        depth: usize,
    ) -> Result<(), DviError> {
        if depth > MAX_VF_DEPTH {
            return Ok(());
        }
        match op {
            Op::SetChar(code) | Op::PutChar(code) => {
                let advance = matches!(op, Op::SetChar(_));
                let Some(font) = font else {
                    self.warnings
                        .push("character set with no font selected".to_string());
                    return Ok(());
                };
                self.set_char(converter, page, font, code, regs, depth)?;
                if advance {
                    regs.h += font.width(code);
                }
            }
            Op::SetRule { height, width } => {
                self.rule(page, regs, height, width);
                regs.h += width;
            }
            Op::PutRule { height, width } => self.rule(page, regs, height, width),
            Op::Right(d) => regs.h += d,
            Op::Down(d) => regs.v += d,
            Op::W(d) => {
                if let Some(d) = d {
                    regs.w = d;
                }
                regs.h += regs.w;
            }
            Op::X(d) => {
                if let Some(d) = d {
                    regs.x = d;
                }
                regs.h += regs.x;
            }
            Op::Y(d) => {
                if let Some(d) = d {
                    regs.y = d;
                }
                regs.v += regs.y;
            }
            Op::Z(d) => {
                if let Some(d) = d {
                    regs.z = d;
                }
                regs.v += regs.z;
            }
            Op::Nop => {}
            _ => {}
        }
        Ok(())
    }
}

/// Size in sp of a graphic included with a dvips `PSfile=` special, from its
/// bounding box and the `rwi`/`rhi` scaling keys (tenths of a big point).
pub fn parse_psfile(arguments: &str) -> Option<(Sp, Sp)> {
    let mut keys = HashMap::new();
    for word in arguments.split_whitespace().skip(1) {
        if let Some((key, value)) = word.split_once('=')
            && let Ok(value) = value.parse::<f64>()
        {
            keys.insert(key, value);
        }
    }
    let natural_w = keys.get("urx")? - keys.get("llx").unwrap_or(&0.0);
    let natural_h = keys.get("ury")? - keys.get("lly").unwrap_or(&0.0);
    if natural_w <= 0.0 || natural_h <= 0.0 {
        return None;
    }
    let (w_bp, h_bp) = match (keys.get("rwi"), keys.get("rhi")) {
        (Some(rwi), Some(rhi)) => (rwi / 10.0, rhi / 10.0),
        (Some(rwi), None) => (rwi / 10.0, rwi / 10.0 * natural_h / natural_w),
        (None, Some(rhi)) => (rhi / 10.0 * natural_w / natural_h, rhi / 10.0),
        (None, None) => (natural_w, natural_h),
    };
    let sp = |bp: f64| (bp * fastex_display::SP_PER_BP).round() as Sp;
    Some((sp(w_bp), sp(h_bp)))
}

/// Parses the argument of a `papersize=` special (dvips syntax: `W,H` with TeX units).
pub fn parse_papersize(text: &str) -> Option<(Sp, Sp)> {
    let (w, h) = text.split_once(',')?;
    Some((parse_dimen(w)?, parse_dimen(h)?))
}

fn parse_dimen(text: &str) -> Option<Sp> {
    let text = text.trim().replace("true", "");
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = text.split_at(split);
    let value: f64 = number.trim().parse().ok()?;
    let per_unit = match unit.trim() {
        "pt" => 65536.0,
        "bp" => fastex_display::SP_PER_BP,
        "in" => SP_PER_INCH,
        "mm" => SP_PER_INCH / 25.4,
        "cm" => SP_PER_INCH / 2.54,
        "pc" => 12.0 * 65536.0,
        "sp" => 1.0,
        "dd" => 1238.0 / 1157.0 * 65536.0,
        "cc" => 12.0 * 1238.0 / 1157.0 * 65536.0,
        _ => return None,
    };
    Some((value * per_unit).round() as Sp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_graphicx_psfile() {
        let (w, h) = parse_psfile(r#""fig.eps" llx=0 lly=0 urx=200 ury=100 rwi=1000"#).unwrap();
        assert_eq!(w, (100.0 * fastex_display::SP_PER_BP).round() as i32);
        assert_eq!(h, (50.0 * fastex_display::SP_PER_BP).round() as i32);
    }

    #[test]
    fn parses_latex_papersize() {
        let (w, h) = parse_papersize("614.295pt,794.96999pt").unwrap();
        assert_eq!(w, (614.295f64 * 65536.0).round() as i32);
        assert!((h as f64 / fastex_display::SP_PER_BP - 792.0).abs() < 0.01);
        let (w, _) = parse_papersize("210mm,297mm").unwrap();
        assert!((w as f64 / fastex_display::SP_PER_BP - 595.276).abs() < 0.01);
    }
}
