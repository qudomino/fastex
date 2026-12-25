//! pdfTeX's PDF mode: `\shipout` with `\pdfoutput>0` places pages through
//! `pdf_ship_out`, tracking the positions, origin moves, colour stacks, matrices and
//! objects that pdfTeX tracks, and paints the display list as the PDF it would write
//! would look. No PDF file is written.

use crate::arith::{Arith, MAX_DIMEN, ext_xn_over_d};
use crate::codes;
use crate::engine::{Engine, R};
use crate::hash::{H128, h2};
use crate::lists::tex_round;
use crate::node::*;
use crate::pack::end_lr_type;
use crate::pdfobj::{Ident as ObjKey, ObjType, PdfObjects, Written};
use crate::pdfwhatsit::*;
use crate::segments::Uses;
use crate::state::FontExpansionField;
use crate::stretched::{FIRST_STRETCHED, outlives_restore};
use crate::token::TokList;
use fastex_display::annotation::{self, Border};
use fastex_display::graphics::{Canvas, Group, ImageRef, Matrix, PdfPart, is_transparency_group, user_to_device};
use fastex_display::{FontId, GlyphId, Page};
use rustc_hash::FxHashSet;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

pub const ONE_BP: i32 = 65782;
pub const ONE_HUNDRED_BP: i32 = 6578176;
pub const ONE_HUNDRED_INCH: i32 = 473628672;
const TEN_POW: [i32; 10] = [1, 10, 100, 1000, 10000, 100000, 1000000, 10000000, 100000000, 1000000000];
const COLOR_DEFAULT: &str = "0 g 0 G";
const PAGES_TREE_KIDS_MAX: i32 = 6;
const BILLION: f64 = 1_000_000_000.0;
const PDF_MAX_LINK_LEVEL: usize = 10;

/// `divide_scaled`: `s / m` rounded to `dd` decimal digits, and the part of `s` it accounts for.
pub fn divide_scaled(s: i32, m: i32, dd: usize) -> (i32, i32) {
    let mut sign = 1i64;
    let (mut s, mut m) = (s as i64, m as i64);
    if s < 0 {
        sign = -sign;
        s = -s;
    }
    if m < 0 {
        sign = -sign;
        m = -m;
    }
    if m == 0 {
        return (0, 0);
    }
    let mut q = s / m;
    let mut r = s % m;
    for _ in 0..dd {
        q = 10 * q + (10 * r) / m;
        r = (10 * r) % m;
    }
    if 2 * r >= m {
        q += 1;
        r -= m;
    }
    let out = sign * (s - r / TEN_POW[dd.min(9)] as i64);
    ((sign * q) as i32, out as i32)
}

/// The leading integer of `s` as C's `strtol` reads it, and the rest of `s`.
fn strtol(s: &str) -> Option<(i64, &str)> {
    let t = s.trim_start();
    let sign_len = usize::from(t.starts_with(['+', '-']));
    let digits = t[sign_len..].bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let (number, rest) = t.split_at(sign_len + digits);
    Some((number.parse().unwrap_or(0), rest))
}

/// A PostScript font name without the `-Slant_<n>` and `-Extend_<n>` suffixes pdfTeX
/// adds for slanted and extended fonts, with those amounts in thousandths, as
/// `lookup_fontmap` splits them.
fn split_slant_extend(name: &str) -> (&str, i64, i64) {
    if let Some(at) = name.find("-Slant_") {
        let Some((slant, rest)) = strtol(&name[at + 7..]) else { return (name, 0, 0) };
        if rest.is_empty() {
            return (&name[..at], slant, 0);
        }
        if let Some(e) = rest.find("-Extend_")
            && let Some((extend, "")) = strtol(&rest[e + 8..])
        {
            return (&name[..at], slant, extend);
        }
        return (name, 0, 0);
    }
    if let Some(at) = name.find("-Extend_")
        && let Some((extend, "")) = strtol(&name[at + 8..])
    {
        return (&name[..at], 0, extend);
    }
    (name, 0, 0)
}

#[derive(Clone)]
pub(crate) struct ColorStack {
    page_stack: Vec<Option<String>>,
    form_stack: Vec<Option<String>>,
    page_current: Option<String>,
    form_current: Option<String>,
    literal_mode: u8,
    page_start: bool,
}

#[derive(Clone)]
struct FontRecord {
    used: bool,
    num: i32,
    /// Whether it has printed a character that the font whose file it uses contains.
    shows_chars: bool,
    map: Option<Option<fastex_font::map::MapEntry>>,
}

#[derive(Clone)]
enum DisplayFont {
    Native(FontId, std::sync::Arc<[Option<GlyphId>; 256]>),
    Virtual { name: String, size: i32, expand: i32 },
    None,
}

/// How a font's characters are drawn: by `font`, moved right by `shift`.
#[derive(Clone)]
struct DisplaySource {
    font: DisplayFont,
    shift: i32,
}

/// What a shipped page carries besides its drawing: annotations, links and
/// destinations with their rectangles in sp from the page's top-left corner.
#[derive(Clone, Debug, Default)]
pub struct PageMarks {
    pub annotations: Vec<Mark>,
}

#[derive(Clone, Debug)]
pub struct Mark {
    pub kind: MarkKind,
    pub objnum: i32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    /// The border a viewer draws around a link.
    pub border: Option<Border>,
}

#[derive(Clone, Debug)]
pub enum MarkKind {
    Annot(String),
    Link { attr: Option<String>, action: String },
    Dest(String),
    Thread,
}

#[derive(Clone)]
struct LinkLevel {
    nesting: i32,
    node: (Dims, i32, Option<TokList>, Rc<Action>),
    mark: usize,
}

/// What the PDF backend derives from fonts and the map file, kept across
/// checkpoints since it does not change what the job does.
#[derive(Default)]
struct PdfCaches {
    font_store: Option<fastex_font::FontStore>,
    display_fonts: Vec<Option<DisplaySource>>,
    display_stretched_fonts: Vec<Option<DisplaySource>>,
    vf_items: HashMap<(u32, u32), Vec<fastex_display::Item>>,
    vf_stream: Option<fastex_dvi::convert::PageStream>,
}

impl Clone for PdfCaches {
    fn clone(&self) -> Self {
        PdfCaches::default()
    }
}

impl PdfCaches {
    /// Drops what belongs to fonts numbered `count` and up, which a restored job
    /// may load again as different fonts.
    fn forget_fonts_from(&mut self, count: usize) {
        self.display_fonts.truncate(count);
        self.vf_items.retain(|&(f, _), _| outlives_restore(f as usize, count));
    }

    fn forget_stretched_fonts_after(&mut self, count: usize) {
        self.display_stretched_fonts.truncate(count);
        self.vf_items.retain(|&(f, _), _| (f as usize) < FIRST_STRETCHED + count);
    }
}

/// Everything pdfTeX's PDF backend keeps between pages. Clones share the large
/// tables until they change, so a checkpoint is a clone.
#[derive(Clone)]
pub struct PdfState {
    pub cur_file_name: Option<String>,
    pub aborted: bool,
    pub objs: PdfObjects,
    pub last_obj: i32,
    pub last_xform: i32,
    pub last_ximage: i32,
    pub last_ximage_pages: i32,
    pub last_ximage_colordepth: i32,
    pub last_annot: i32,
    pub last_link: i32,
    pub last_x_pos: i32,
    pub last_y_pos: i32,
    pub retval: i32,
    pub mem_ptr: i32,
    pub warn_pdfpagebox: bool,
    pub space_font_name: String,
    pub map_items: Vec<(bool, String)>,
    pub document_toks: Vec<(u32, TokList)>,
    pub catalog_openaction: i32,
    pub total_pages: i32,
    pub font_num: Vec<i32>,
    pub marks: Rc<Vec<Rc<PageMarks>>>,
    pub(crate) colorstacks: Vec<ColorStack>,
    page_mode: bool,
    matrix_stack: Vec<[f64; 6]>,
    pos_stack: Vec<(i32, i32, usize)>,
    last_rect: (i32, i32, i32, i32),
    version_written: bool,
    fixed_major: i32,
    fixed_minor: i32,
    fixed_decimal_digits: usize,
    fixed_pdfoutput: Option<i32>,
    fixed_draftmode: i32,
    fixed_image_hicolor: i32,
    fixed_image_apply_gamma: i32,
    min_bp_val: i32,
    init_output: bool,
    fonts: Vec<FontRecord>,
    /// The stretched fonts that have been drawn. No hash has them, since a document can
    /// only tell by a warning (`Engine::font_order_hash`).
    stretched_fonts_drawn: Rc<FxHashSet<u32>>,
    map_read: bool,
    map_flushed: bool,
    map_overrides: HashMap<String, Option<fastex_font::map::MapEntry>>,
    encodings: HashMap<String, bool>,
    caches: PdfCaches,
    outline_count: i32,
    transparent_page_group: i32,
    page_group_val: i32,
    link_stack: Vec<LinkLevel>,
    gen_running_link: bool,
    thread: Option<ThreadState>,
    pub output_file_name: Option<String>,
    pub dest_names: i32,
    pub dvi_page_height: i32,
    replaced_fonts: Vec<(String, u64, u64, bool)>,
    log_ends_with_report: bool,
}

#[derive(Clone)]
struct ThreadState {
    dims: Dims,
    id: Ident,
    level: i32,
    last: Option<usize>,
}

impl Default for PdfState {
    fn default() -> Self {
        PdfState {
            cur_file_name: None,
            aborted: false,
            objs: PdfObjects::default(),
            last_obj: 0,
            last_xform: 0,
            last_ximage: 0,
            last_ximage_pages: 0,
            last_ximage_colordepth: 0,
            last_annot: 0,
            last_link: 0,
            last_x_pos: 0,
            last_y_pos: 0,
            retval: 0,
            mem_ptr: 1,
            warn_pdfpagebox: true,
            space_font_name: "pdftexspace".into(),
            map_items: Vec::new(),
            document_toks: Vec::new(),
            catalog_openaction: 0,
            total_pages: 0,
            font_num: Vec::new(),
            marks: Rc::default(),
            colorstacks: vec![ColorStack {
                page_stack: Vec::new(),
                form_stack: Vec::new(),
                page_current: Some(COLOR_DEFAULT.into()),
                form_current: Some(COLOR_DEFAULT.into()),
                literal_mode: DIRECT_ALWAYS,
                page_start: true,
            }],
            page_mode: false,
            matrix_stack: Vec::new(),
            pos_stack: Vec::new(),
            last_rect: (0, 0, 0, 0),
            version_written: false,
            fixed_major: 1,
            fixed_minor: 4,
            fixed_decimal_digits: 3,
            fixed_pdfoutput: None,
            fixed_draftmode: 0,
            fixed_image_hicolor: 1,
            fixed_image_apply_gamma: 0,
            min_bp_val: 66,
            init_output: false,
            fonts: Vec::new(),
            stretched_fonts_drawn: Rc::default(),
            map_read: false,
            map_flushed: false,
            map_overrides: HashMap::new(),
            encodings: HashMap::new(),
            caches: PdfCaches::default(),
            outline_count: 0,
            transparent_page_group: 0,
            page_group_val: 0,
            link_stack: Vec::new(),
            gen_running_link: true,
            thread: None,
            output_file_name: None,
            dest_names: 0,
            dvi_page_height: 0,
            replaced_fonts: Vec::new(),
            log_ends_with_report: false,
        }
    }
}

impl PdfState {
    pub fn new_colorstack(&mut self, init: String, mode: u8, page_start: bool) -> i32 {
        if self.colorstacks.len() >= 32768 {
            return -1;
        }
        let init = (!init.is_empty()).then_some(init);
        self.colorstacks.push(ColorStack {
            page_stack: Vec::new(),
            form_stack: Vec::new(),
            page_current: init.clone(),
            form_current: init,
            literal_mode: mode,
            page_start,
        });
        self.colorstacks.len() as i32 - 1
    }

    fn font(&mut self, f: u32) -> &mut FontRecord {
        let f = f as usize;
        if self.fonts.len() <= f {
            self.fonts.resize(f + 1, FontRecord { used: false, num: 0, shows_chars: false, map: None });
            self.font_num.resize(f + 1, 0);
        }
        &mut self.fonts[f]
    }

    /// The font whose object `f` shares: `f` itself or a font of the same name.
    pub fn font_owner(&mut self, f: u32) -> u32 {
        let n = self.font(f).num;
        if n < 0 { (-n) as u32 } else { f }
    }

    pub fn add_outline(&mut self, _k: i32, _count: i32, _attr: bool, _title: TokList) {
        self.outline_count += 1;
    }

    /// Puts back the state of a checkpoint, keeping this state's caches except
    /// what they hold for fonts numbered `font_count` and up.
    pub(crate) fn restore_from(&mut self, saved: &PdfState, font_count: usize) {
        let mut caches = std::mem::take(&mut self.caches);
        caches.forget_fonts_from(font_count);
        *self = saved.clone();
        self.caches = caches;
    }

    pub(crate) fn forget_stretched_fonts_after(&mut self, count: usize) {
        self.caches.forget_stretched_fonts_after(count);
    }

    pub(crate) fn hash(&self) -> crate::hash::H128 {
        let mut s = crate::pdfobj::StateSink(crate::hash::Stream::new(crate::hash::Domain::Pdf));
        self.objs.hash_into(&mut s);
        let opt_str = |s: &mut crate::pdfobj::StateSink, v: &Option<String>| match v {
            None => s.int(-1),
            Some(v) => s.bytes(v.as_bytes()),
        };
        opt_str(&mut s, &self.cur_file_name);
        opt_str(&mut s, &self.output_file_name);
        for x in [
            self.last_obj,
            self.last_xform,
            self.last_ximage,
            self.last_ximage_pages,
            self.last_ximage_colordepth,
            self.last_annot,
            self.last_link,
            self.last_x_pos,
            self.last_y_pos,
            self.retval,
            self.mem_ptr,
            self.catalog_openaction,
            self.total_pages,
            self.fixed_major,
            self.fixed_minor,
            self.fixed_pdfoutput.unwrap_or(i32::MIN),
            self.fixed_draftmode,
            self.fixed_image_hicolor,
            self.fixed_image_apply_gamma,
            self.min_bp_val,
            self.outline_count,
            self.transparent_page_group,
            self.page_group_val,
            self.dest_names,
            self.dvi_page_height,
            self.last_rect.0,
            self.last_rect.1,
            self.last_rect.2,
            self.last_rect.3,
        ] {
            s.int(x as i64);
        }
        s.int(self.fixed_decimal_digits as i64);
        s.int(self.log_ends_with_report as i64);
        for b in [
            self.aborted,
            self.warn_pdfpagebox,
            self.page_mode,
            self.version_written,
            self.init_output,
            self.map_read,
            self.map_flushed,
            self.gen_running_link,
            self.fixed_pdfoutput.is_some(),
        ] {
            s.int(b as i64);
        }
        s.bytes(self.space_font_name.as_bytes());
        s.int(self.map_items.len() as i64);
        for (flag, line) in &self.map_items {
            s.int(*flag as i64);
            s.bytes(line.as_bytes());
        }
        s.int(self.document_toks.len() as i64);
        for (kind, toks) in &self.document_toks {
            s.int(*kind as i64);
            s.toks(Some(toks));
        }
        s.int(self.font_num.len() as i64);
        for &n in &self.font_num {
            s.int(n as i64);
        }
        s.int(self.fonts.len() as i64);
        for f in &self.fonts {
            s.int(f.used as i64);
            s.int(f.num as i64);
            s.int(f.shows_chars as i64);
            s.bytes(format!("{:?}", f.map).as_bytes());
        }
        s.int(self.marks.len() as i64);
        s.bytes(format!("{:?}", self.marks.last()).as_bytes());
        s.int(self.colorstacks.len() as i64);
        for c in &self.colorstacks {
            for v in c.page_stack.iter().chain(&c.form_stack).chain([&c.page_current, &c.form_current]) {
                opt_str(&mut s, v);
            }
            s.int(c.page_stack.len() as i64);
            s.int(c.literal_mode as i64 + 256 * c.page_start as i64);
        }
        s.int(self.matrix_stack.len() as i64);
        for m in &self.matrix_stack {
            for v in m {
                s.0.push(v.to_bits());
            }
        }
        s.int(self.pos_stack.len() as i64);
        for &(x, y, n) in &self.pos_stack {
            s.int(x as i64);
            s.int(y as i64);
            s.int(n as i64);
        }
        let mut overrides: Vec<_> = self.map_overrides.iter().map(|(k, v)| format!("{k}{v:?}")).collect();
        overrides.sort();
        let mut encodings: Vec<_> = self.encodings.iter().map(|(k, v)| format!("{k}{v}")).collect();
        encodings.sort();
        for line in overrides.iter().chain([&String::new()]).chain(&encodings) {
            s.bytes(line.as_bytes());
        }
        s.int(self.link_stack.len() as i64);
        for l in &self.link_stack {
            s.int(l.nesting as i64);
            s.int(l.mark as i64);
            s.bytes(format!("{:?}", (&l.node.0, l.node.1, &l.node.2, &l.node.3)).as_bytes());
        }
        match &self.thread {
            None => s.int(-1),
            Some(t) => {
                s.bytes(format!("{:?}", (&t.dims, t.level, t.last, &t.id)).as_bytes());
            }
        }
        s.int(self.replaced_fonts.len() as i64);
        for (name, slant, extend, full) in &self.replaced_fonts {
            s.bytes(name.as_bytes());
            s.0.push(*slant);
            s.0.push(*extend);
            s.int(*full as i64);
        }
        s.0.finish()
    }
}

/// Where the ship-out stands: pdfTeX's `cur_h`, `cur_v` and the PDF page state.
struct Ship {
    cur_h: i32,
    cur_v: i32,
    cur_s: i32,
    doing_leaders: bool,
    origin_h: i32,
    origin_v: i32,
    doing_text: bool,
    shipping_page: bool,
    page_height: i32,
    form_height: i32,
    lr: Vec<u8>,
    lr_problems: i32,
    canvas: Option<Canvas>,
    page: Option<Page>,
    obj_list: Vec<i32>,
    xform_list: Vec<i32>,
    ximage_list: Vec<i32>,
    annot_list: Vec<i32>,
    link_list: Vec<i32>,
    dest_list: Vec<i32>,
    bead_count: i32,
    marks: PageMarks,
    span: Span,
}

impl Ship {
    fn items(&self) -> usize {
        self.page.as_ref().map_or(0, |p| p.items.len())
    }

    fn give_span_to_items_from(&mut self, first: usize) {
        if let (Some(page), Some(id)) = (self.page.as_mut(), self.span.id()) {
            page.items[first..].iter_mut().for_each(|item| item.span = Some(id));
        }
    }
}

impl Engine {
    fn dimen(&self, code: u32) -> i32 {
        self.st.eqtb.dimen(code)
    }

    /// `check_pdfversion`: fixes the PDF version and the other settings that may not
    /// change once output has started.
    pub fn check_pdfversion(&mut self) -> R<()> {
        if self.pdf.version_written {
            if self.pdf.fixed_minor != self.int_par(codes::PDF_MINOR_VERSION_CODE)
                || self.pdf.fixed_major != self.int_par(codes::PDF_MAJOR_VERSION_CODE)
            {
                return Err(
                    self.pdf_error("setup", "PDF version cannot be changed after data is written to the PDF file")
                );
            }
            return Ok(());
        }
        self.pdf.version_written = true;
        if self.int_par(codes::PDF_MAJOR_VERSION_CODE) < 1 {
            self.print_err("pdfTeX error (invalid pdfmajorversion)");
            self.print_ln();
            self.help(&["The pdfmajorversion must be 1 or greater.", "I changed this to 1."]);
            let v = self.int_par(codes::PDF_MAJOR_VERSION_CODE);
            self.int_error(v)?;
            self.set_int(codes::PDF_MAJOR_VERSION_CODE, 1);
        }
        let minor = self.int_par(codes::PDF_MINOR_VERSION_CODE);
        if !(0..=9).contains(&minor) {
            self.print_err("pdfTeX error (invalid pdfminorversion)");
            self.print_ln();
            self.help(&["The pdfminorversion must be between 0 and 9.", "I changed this to 4."]);
            self.int_error(minor)?;
            self.set_int(codes::PDF_MINOR_VERSION_CODE, 4);
        }
        self.pdf.fixed_major = self.int_par(codes::PDF_MAJOR_VERSION_CODE);
        self.pdf.fixed_minor = self.int_par(codes::PDF_MINOR_VERSION_CODE);
        self.pdf.fixed_image_hicolor = self.int_par(codes::PDF_IMAGE_HICOLOR_CODE).clamp(0, 1);
        self.pdf.fixed_image_apply_gamma = self.int_par(codes::PDF_IMAGE_APPLY_GAMMA_CODE).clamp(0, 1);
        let mut level = self.int_par(codes::PDF_OBJCOMPRESSLEVEL_CODE).clamp(0, 3);
        self.pdf.fixed_draftmode = self.int_par(codes::PDF_DRAFTMODE_CODE).clamp(0, 1);
        if (self.pdf.fixed_major > 1 || self.pdf.fixed_minor >= 5) && level > 0 {
            self.pdf.objs.os_enable = true;
        } else {
            if level > 0 {
                self.pdf_warning(
                    "Object streams",
                    "\\pdfobjcompresslevel > 0 requires PDF-1.5 or greater. Object streams disabled now.",
                    true,
                    true,
                );
                level = 0;
            }
            self.pdf.objs.os_enable = false;
        }
        self.pdf.objs.objcompresslevel = level;
        self.ensure_pdf_open();
        self.fix_pdfoutput()?;
        if self.pdf.fixed_draftmode > 0 {
            self.pdf.objs.objcompresslevel = 0;
        }
        Ok(())
    }

    fn set_int(&mut self, code: u32, v: i32) {
        let level = self.st.eqtb.int_level(code);
        self.st.write(crate::state::Loc::IntPar(code as u16), v, level);
    }

    fn ensure_pdf_open(&mut self) {
        if self.pdf.output_file_name.is_some() {
            return;
        }
        if self.job_name.is_none() {
            self.open_log_file();
        }
        let job = self.job_name.clone().unwrap_or_else(|| "texput".into());
        let name = format!("{job}.pdf");
        self.create_empty_file(&name);
        self.pdf.output_file_name = Some(name);
    }

    fn fix_pdfoutput(&mut self) -> R<()> {
        let out = self.int_par(codes::PDF_OUTPUT_CODE);
        match self.pdf.fixed_pdfoutput {
            None => self.pdf.fixed_pdfoutput = Some(out),
            Some(f) if f != out => {
                return Err(
                    self.pdf_error("setup", "\\pdfoutput can only be changed before anything is written to the output")
                );
            }
            _ => {}
        }
        Ok(())
    }

    /// The shipped pages' annotations, links and destinations.
    pub fn pdf_page_marks(&self) -> &[Rc<PageMarks>] {
        &self.pdf.marks
    }

    /// `ship_out`: DVI or PDF according to `\pdfoutput`.
    pub fn ship_out(&mut self, p: Rc<BoxNode>) -> R<()> {
        if self.trial.is_some() {
            return self.ship_out_in_trial();
        }
        self.segments.uses(Uses::OUTSIDE);
        self.fix_pdfoutput()?;
        if self.int_par(codes::PDF_OUTPUT_CODE) > 0 { self.pdf_ship_out(p, true) } else { self.dvi_ship_out(p) }
    }

    fn init_pdf_output(&mut self) -> R<()> {
        if self.pdf.init_output {
            return Ok(());
        }
        self.check_pdfversion()?;
        self.prepare_mag()?;
        let dd = self.int_par(codes::PDF_DECIMAL_DIGITS_CODE).clamp(0, 4) as usize;
        self.pdf.fixed_decimal_digits = dd;
        self.pdf.min_bp_val = divide_scaled(ONE_HUNDRED_BP, TEN_POW[dd + 2], 0).0;
        self.pdf.init_output = true;
        Ok(())
    }

    pub(crate) fn pdf_ship_form(&mut self, k: i32) -> R<()> {
        let Some(b) = self.pdf.objs.xform(k).map(|x| x.content.clone()) else { return Ok(()) };
        self.pdf_ship(b, false, k)
    }

    fn pdf_ship_out(&mut self, p: Rc<BoxNode>, shipping_page: bool) -> R<()> {
        self.pdf_ship(p, shipping_page, 0)
    }

    fn pdf_ship(&mut self, p: Rc<BoxNode>, shipping_page: bool, form: i32) -> R<()> {
        let tracing = self.int_par(codes::TRACING_OUTPUT_CODE) > 0;
        if tracing {
            self.print_nl("");
            self.print_ln();
            self.print_raw("Completed box being shipped out");
        }
        self.init_pdf_output()?;
        if shipping_page {
            if self.out.term_offset > self.out.max_print_line - 9 {
                self.print_ln();
            } else if self.out.term_offset > 0 || self.out.file_offset > 0 {
                self.print_char(b' ' as u32);
            }
            self.print_char(b'[' as u32);
            let mut j = 9;
            while self.st.eqtb.count(j) == 0 && j > 0 {
                j -= 1;
            }
            for k in 0..=j {
                self.print_int(self.st.eqtb.count(k));
                if k < j {
                    self.print_char(b'.' as u32);
                }
            }
        }
        if tracing {
            if shipping_page {
                self.print_char(b']' as u32);
            }
            self.begin_diagnostic();
            self.show_list(&[Node::Box(p.clone())]);
            self.end_diagnostic(true);
        }
        let mut lr_problems = 0;
        if self.pdf_huge_page(&p)? {
            lr_problems = self.pdf_ship_box(&p, shipping_page, form)?;
        }
        if lr_problems > 0 {
            self.print_ln();
            self.print_nl("\\endL or \\endR problem (");
            self.print_int(lr_problems / 10000);
            self.print_raw(" missing, ");
            self.print_int(lr_problems % 10000);
            self.print_raw(" extra");
            self.print_char(b')' as u32);
            self.print_ln();
        }
        if !tracing && shipping_page {
            self.print_char(b']' as u32);
        }
        self.dead_cycles = 0;
        self.report_memory_usage();
        Ok(())
    }

    fn pdf_huge_page(&mut self, p: &Rc<BoxNode>) -> R<bool> {
        let h_offset = self.dimen(codes::H_OFFSET_CODE);
        let v_offset = self.dimen(codes::V_OFFSET_CODE);
        if p.height > MAX_DIMEN
            || p.depth > MAX_DIMEN
            || p.height + p.depth + v_offset > MAX_DIMEN
            || p.width + h_offset > MAX_DIMEN
        {
            self.print_err("Huge page cannot be shipped out");
            self.help(&[
                "The page just created is more than 18 feet tall or",
                "more than 18 feet wide, so I suspect something went wrong.",
            ]);
            self.error()?;
            if self.int_par(codes::TRACING_OUTPUT_CODE) <= 0 {
                self.begin_diagnostic();
                self.print_nl("The following box has been deleted:");
                self.show_list(&[Node::Box(p.clone())]);
                self.end_diagnostic(true);
            }
            return Ok(false);
        }
        let d = &mut self.dvi;
        d.max_v = d.max_v.max(p.height + p.depth + v_offset);
        d.max_h = d.max_h.max(p.width + h_offset);
        Ok(true)
    }

    fn pdf_ship_box(&mut self, p: &Rc<BoxNode>, shipping_page: bool, form: i32) -> R<i32> {
        self.fix_pdfoutput()?;
        self.prepare_mag()?;
        let resources = self.pdf.objs.new_objnum();
        self.pdf.page_group_val = 0;
        let mag = self.int_par(codes::MAG_CODE);
        let (mut ship, width, height);
        if shipping_page {
            let h_off = self.dimen(codes::PDF_H_ORIGIN_CODE) + self.dimen(codes::H_OFFSET_CODE);
            let v_off = self.dimen(codes::PDF_V_ORIGIN_CODE) + self.dimen(codes::V_OFFSET_CODE);
            width = match self.dimen(codes::PDF_PAGE_WIDTH_CODE) {
                0 => p.width + 2 * h_off,
                w => w,
            };
            height = match self.dimen(codes::PDF_PAGE_HEIGHT_CODE) {
                0 => p.height + p.depth + 2 * v_off,
                h => h,
            };
            let page_obj = self.pdf.objs.get(ObjType::Page, ObjKey::Num(self.pdf.total_pages + 1));
            self.pdf.objs.mark_set(page_obj);
            let content = self.pdf.objs.new_objnum();
            self.pdf.objs.begin_obj(content, 0);
            ship = self.new_ship(h_off, p.height + v_off, height, true);
        } else {
            width = p.width;
            height = p.height + p.depth;
            self.pdf.objs.begin_obj(form, 0);
            ship = self.new_ship(0, p.height, height, false);
            ship.form_height = height;
        }
        let scaled = |v: i32| if mag == 1000 { v } else { Arith::default().round_xn_over_d(v, mag, 1000) };
        if self.display.is_some() {
            let mut page = Page::new(scaled(width), scaled(height));
            let mut base = user_to_device();
            if mag != 1000 && shipping_page {
                let m = mag as f64 / 1000.0;
                base = base.pre(&Matrix([m, 0.0, 0.0, m, 0.0, 0.0]));
            }
            let mut canvas = Canvas::new(page.height, base);
            let dict = match shipping_page {
                true => self.st.eqtb.toks_par(codes::PDF_PAGE_RESOURCES_LOC).clone(),
                false => self.pdf.objs.xform(form).and_then(|f| f.resources.clone()),
            };
            if let Some(dict) = dict {
                canvas.set_resources(&self.dictionary_entries(&dict));
            }
            if let Some(attr) = self.pdf.objs.xform(form).and_then(|f| f.attr.clone()) {
                let entries = self.dictionary_entries(&attr);
                page.transparency_group = is_transparency_group(&entries);
                canvas.begin_xobject(&entries);
            }
            ship.canvas = Some(canvas);
            ship.page = Some(page);
        }
        self.pdf.pos_stack.clear();
        self.pdf.page_mode = shipping_page;
        if shipping_page {
            self.colorstack_startpage(&mut ship);
        }
        let r = match p.kind {
            BoxKind::V => self.pdf_vlist_out(&mut ship, p),
            BoxKind::H => self.pdf_hlist_out(&mut ship, p),
        };
        r?;
        if shipping_page {
            self.pdf.total_pages += 1;
        }
        ship.doing_text = false;
        if !self.pdf.pos_stack.is_empty() {
            let n = self.pdf.pos_stack.len();
            let what = if shipping_page { "page" } else { "form" };
            return Err(self.pdftex_fail(&format!("{n} unmatched \\pdfsave after {what} shipout")));
        }
        if shipping_page {
            let page_obj = self.pdf.objs.get(ObjType::Page, ObjKey::Num(self.pdf.total_pages));
            self.pdf.objs.begin_obj(page_obj, 1);
            if self.pdf.total_pages % PAGES_TREE_KIDS_MAX == 1 {
                self.pdf.objs.create(ObjType::Pages, ObjKey::Num(PAGES_TREE_KIDS_MAX));
            }
            self.pdf.objs.end_obj();
        }
        for k in ship.obj_list.clone() {
            if !self.pdf.objs.is_written(k) {
                self.pdf_write_obj(k)?;
            }
        }
        for k in ship.ximage_list.clone() {
            if !self.pdf.objs.is_written(k) {
                self.pdf_write_image(k)?;
            }
        }
        for k in ship.xform_list.clone() {
            if !self.pdf.objs.is_written(k) {
                let saved = self.pdf.page_group_val;
                self.pdf_ship_form(k)?;
                self.pdf.page_group_val = saved;
            }
        }
        if shipping_page {
            for k in ship.annot_list.iter().chain(&ship.link_list).chain(&ship.dest_list) {
                self.pdf.objs.begin_obj(*k, 1);
                self.pdf.objs.end_obj();
            }
            for _ in 0..ship.bead_count {
                let b = self.pdf.objs.new_objnum();
                self.pdf.objs.begin_obj(b, 1);
                self.pdf.objs.end_obj();
            }
        }
        self.pdf.objs.begin_obj(resources, 1);
        self.pdf.objs.end_obj();
        let lr_problems = ship.lr_problems;
        if let (Some(mut page), Some(canvas)) = (ship.page.take(), ship.canvas.take()) {
            page.unsupported.extend(canvas.unsupported().keys().cloned());
            self.resolve_groups(&mut page);
            if shipping_page {
                for mark in &ship.marks.annotations {
                    if let Some(border) = &mark.border {
                        let [left, top, right, bottom] = [mark.left, mark.top, mark.right, mark.bottom].map(scaled);
                        annotation::draw_border(&mut page, border, left, top, right, bottom);
                    }
                }
                if let Some(d) = self.display.as_deref_mut() {
                    d.add_page(page);
                }
            } else if let Some(x) = self.pdf.objs.xform_mut(form) {
                let page = Arc::new(page);
                x.display = Some(page.clone());
                if let Some(d) = self.display.as_deref_mut() {
                    d.pdf_objects.push((form, Written::Form(page)));
                }
            }
        }
        if shipping_page {
            Rc::make_mut(&mut self.pdf.marks).push(Rc::new(std::mem::take(&mut ship.marks)));
        }
        Ok(lr_problems)
    }

    fn dictionary_entries(&mut self, tokens: &TokList) -> Vec<u8> {
        self.tokens_to_string(tokens).iter().map(|&c| c as u8).collect()
    }

    fn new_ship(&self, cur_h: i32, cur_v: i32, page_height: i32, shipping_page: bool) -> Ship {
        Ship {
            cur_h,
            cur_v,
            cur_s: -1,
            doing_leaders: false,
            origin_h: 0,
            origin_v: page_height,
            doing_text: false,
            shipping_page,
            page_height,
            form_height: 0,
            lr: Vec::new(),
            lr_problems: 0,
            canvas: None,
            page: None,
            obj_list: Vec::new(),
            xform_list: Vec::new(),
            ximage_list: Vec::new(),
            annot_list: Vec::new(),
            link_list: Vec::new(),
            dest_list: Vec::new(),
            bead_count: 0,
            marks: PageMarks::default(),
            span: Span::NONE,
        }
    }

    /// Group items stand for forms by object number until the forms are shipped;
    /// this imports each form's display list into the page.
    fn resolve_groups(&mut self, page: &mut Page) {
        let pending: Vec<(usize, i32)> = page
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it.kind {
                fastex_display::ItemKind::Group { group, .. } if group.0 >= PENDING_FORM => {
                    Some((i, (group.0 - PENDING_FORM) as i32))
                }
                _ => None,
            })
            .collect();
        let mut imported: HashMap<i32, fastex_display::GroupIndex> = HashMap::new();
        for (i, obj) in pending {
            let index = match imported.get(&obj) {
                Some(&g) => Some(g),
                None => {
                    let form = self.pdf.objs.xform(obj).and_then(|x| x.display.clone());
                    form.map(|f| {
                        let g = page.import_group(&f);
                        imported.insert(obj, g);
                        g
                    })
                }
            };
            match (&mut page.items[i].kind, index) {
                (fastex_display::ItemKind::Group { group, .. }, Some(g)) => *group = g,
                _ => {
                    page.items[i].kind = fastex_display::ItemKind::Placeholder { x: 0, y: 0, width: 0, height: 0 };
                }
            }
        }
    }

    fn pdf_set_origin(&mut self, s: &mut Ship, h: i32, v: i32) {
        let min = self.pdf.min_bp_val;
        if (h - s.origin_h).abs() >= min || (v - s.origin_v).abs() >= min {
            let dd = self.pdf.fixed_decimal_digits + 2;
            let (_, dh) = divide_scaled(h - s.origin_h, ONE_HUNDRED_BP, dd);
            s.origin_h += dh;
            let (_, dv) = divide_scaled(s.origin_v - v, ONE_HUNDRED_BP, dd);
            s.origin_v -= dv;
            if let Some(c) = s.canvas.as_mut() {
                c.translate_sp(dh, dv);
            }
        }
    }

    fn pdf_end_text(&mut self, s: &mut Ship) {
        s.doing_text = false;
    }

    fn pdf_begin_text(&mut self, s: &mut Ship) {
        let ph = s.page_height;
        self.pdf_set_origin(s, 0, ph);
        s.doing_text = true;
    }

    /// `literal`: content for the page in one of pdfTeX's literal modes.
    fn literal(&mut self, s: &mut Ship, text: &[u32], mut mode: u8, warn: bool) {
        let mut start = 0;
        if mode == SCAN_SPECIAL {
            let starts = |p: &str, at: usize| {
                text.len() >= at + p.len() && text[at..at + p.len()].iter().zip(p.chars()).all(|(&a, b)| a == b as u32)
            };
            if !(starts("PDF:", 0) || starts("pdf:", 0)) {
                if warn && !(starts("SRC:", 0) || starts("src:", 0) || text.is_empty()) {
                    self.print_nl("Non-PDF special ignored!");
                    self.print_nl("<special> ");
                    for &c in text.iter().take(65) {
                        self.print(c);
                    }
                    if text.len() > 65 {
                        self.print_raw("...");
                    }
                    self.print_ln();
                }
                return;
            }
            start = 4;
            if starts("direct:", 4) {
                start += 7;
                mode = DIRECT_ALWAYS;
            } else if starts("page:", 4) {
                start += 5;
                mode = DIRECT_PAGE;
            } else {
                mode = SET_ORIGIN;
            }
        }
        match mode {
            SET_ORIGIN => {
                self.pdf_end_text(s);
                let (h, v) = (s.cur_h, s.cur_v);
                self.pdf_set_origin(s, h, v);
            }
            DIRECT_PAGE => self.pdf_end_text(s),
            _ => {}
        }
        if let (Some(c), Some(page)) = (s.canvas.as_mut(), s.page.as_mut()) {
            let bytes: Vec<u8> = text[start..].iter().map(|&c| c as u8).collect();
            c.run(page, &bytes);
        }
    }

    fn literal_str(&mut self, s: &mut Ship, text: &str, mode: u8) {
        let t: Vec<u32> = text.chars().map(|c| c as u32).collect();
        self.literal(s, &t, mode, false);
    }

    fn colorstack_startpage(&mut self, s: &mut Ship) {
        for i in 0..self.pdf.colorstacks.len() {
            let cs = &self.pdf.colorstacks[i];
            if !cs.page_start || cs.page_current.as_deref() == Some(COLOR_DEFAULT) {
                continue;
            }
            let (mode, current) = (cs.literal_mode, cs.page_current.clone());
            if let Some(cur) = current.filter(|c| !c.is_empty()) {
                self.literal_str(s, &cur, mode);
            }
        }
    }

    fn out_colorstack(&mut self, s: &mut Ship, stack: i32, cmd: u8, toks: &Option<TokList>) {
        if stack < 0 || stack as usize >= self.pdf.colorstacks.len() {
            self.print_nl("");
            self.print_raw("Color stack ");
            self.print_int(stack);
            self.print_raw(" is not initialized for use!");
            self.print_nl("");
            return;
        }
        let page_mode = self.pdf.page_mode;
        let data: Option<String> =
            toks.as_ref().map(|t| self.tokens_to_string(t).iter().filter_map(|&c| char::from_u32(c)).collect());
        let cs = &mut self.pdf.colorstacks[stack as usize];
        let mode = cs.literal_mode;
        let (stack_vec, current) = if page_mode {
            (&mut cs.page_stack, &mut cs.page_current)
        } else {
            (&mut cs.form_stack, &mut cs.form_current)
        };
        let out: Option<String> = match cmd {
            COLORSTACK_SET => {
                let d = data.unwrap_or_default();
                *current = Some(d.clone());
                Some(d)
            }
            COLORSTACK_PUSH => {
                let d = data.unwrap_or_default();
                stack_vec.push(current.take());
                *current = (!d.is_empty()).then(|| d.clone());
                Some(d)
            }
            COLORSTACK_POP => {
                if stack_vec.is_empty() {
                    let msg = format!("pop empty color {} stack {stack}", if page_mode { "page" } else { "form" });
                    self.pdftex_warn(&msg);
                    return;
                }
                *current = stack_vec.pop().unwrap();
                current.clone()
            }
            _ => current.clone(),
        };
        if let Some(text) = out.filter(|t| !t.is_empty()) {
            self.literal_str(s, &text, mode);
        }
    }

    fn out_setmatrix(&mut self, s: &mut Ship, toks: &TokList) -> R<()> {
        let text: String = self.tokens_to_string(toks).iter().filter_map(|&c| char::from_u32(c)).collect();
        let nums: Vec<&str> = text.split_whitespace().collect();
        let parsed: Option<Vec<f64>> =
            (nums.len() == 4).then(|| nums.iter().map(|n| n.parse::<f64>().ok()).collect()).flatten();
        if self.pdf.page_mode {
            let Some(m) = parsed else {
                return Err(self.pdf_error("\\pdfsetmatrix", "Unrecognized format."));
            };
            let (h, v) = (s.cur_h as f64, (s.page_height - s.cur_v) as f64);
            let (a, b, c, d) = (m[0], m[1], m[2], m[3]);
            let e = h * (1.0 - a) - v * c;
            let f = v * (1.0 - d) - h * b;
            let z = match self.pdf.matrix_stack.last() {
                Some(y) => [
                    a * y[0] + b * y[2],
                    a * y[1] + b * y[3],
                    c * y[0] + d * y[2],
                    c * y[1] + d * y[3],
                    e * y[0] + f * y[2] + y[4],
                    e * y[1] + f * y[3] + y[5],
                ],
                None => [a, b, c, d, e, f],
            };
            self.pdf.matrix_stack.push(z);
        }
        self.literal_str(s, &format!("{text} 0 0 cm"), SET_ORIGIN);
        Ok(())
    }

    fn matrix_transform_rect(&mut self, llx: i32, lly: i32, urx: i32, ury: i32) -> (i32, i32, i32, i32) {
        match self.pdf.matrix_stack.last().filter(|_| self.pdf.page_mode) {
            None => (llx, lly, urx, ury),
            Some(m) => {
                self.pdf.last_rect = (llx, lly, urx, ury);
                let t = |x: i32, y: i32| {
                    let (x, y) = (x as f64, y as f64);
                    let r = |v: f64| if v > 0.0 { (v + 0.5) as i32 } else { (v - 0.5) as i32 };
                    (r(x * m[0] + y * m[2] + m[4]), r(x * m[1] + y * m[3] + m[5]))
                };
                let pts = [t(llx, lly), t(llx, ury), t(urx, lly), t(urx, ury)];
                (
                    pts.iter().map(|p| p.0).min().unwrap(),
                    pts.iter().map(|p| p.1).min().unwrap(),
                    pts.iter().map(|p| p.0).max().unwrap(),
                    pts.iter().map(|p| p.1).max().unwrap(),
                )
            }
        }
    }

    fn set_rect_dimens(
        &mut self,
        s: &Ship,
        parent: &BoxNode,
        x: i32,
        y: i32,
        d: &Dims,
        margin: i32,
    ) -> (i32, i32, i32, i32) {
        let left = s.cur_h;
        let right = if d.width == NULL_FLAG { x + parent.width } else { s.cur_h + d.width };
        let top = if d.height == NULL_FLAG { y - parent.height } else { s.cur_v - d.height };
        let bottom = if d.depth == NULL_FLAG { y + parent.depth } else { s.cur_v + d.depth };
        let (mut l, mut t, mut r, mut b) = (left, top, right, bottom);
        if s.shipping_page && !self.pdf.matrix_stack.is_empty() {
            let ph = s.page_height;
            let (llx, lly, urx, ury) = self.matrix_transform_rect(l, ph - b, r, ph - t);
            l = llx;
            b = ph - lly;
            r = urx;
            t = ph - ury;
        }
        (l - margin, t - margin, r + margin, b + margin)
    }

    /// The font `f` was expanded from and by how many thousandths, when pdfTeX draws
    /// it as that font scaled horizontally (`get_font_auto_expand_ratio`).
    fn auto_expanded_from(&self, f: usize) -> Option<(usize, i32)> {
        let base = self.font_expansion(f, FontExpansionField::BaseFont);
        let expand = self.font_expand_ratio(f as u32);
        let auto = self.font_expansion(f, FontExpansionField::AutoExpand) != 0;
        (auto && base != 0 && expand != 0).then_some((base as usize, expand))
    }

    /// The font whose characters `f` shows if it stretches or letterspaces others. pdfTeX
    /// makes such a font virtual if it letterspaces a font or stretches a virtual one, and
    /// a PDF object only for the font that it comes to.
    fn font_drawn(&self, mut f: usize) -> usize {
        loop {
            let letterspaced = self.fonts[f].letterspace.map(|l| l.base);
            match letterspaced.or_else(|| self.auto_expanded_from(f).map(|(base, _)| base)) {
                Some(base) => f = base,
                None => return f,
            }
        }
    }

    fn is_virtual_font(&mut self, f: usize) -> bool {
        let store = self.pdf.caches.font_store.get_or_insert_with(fastex_font::FontStore::new);
        store.virtual_font(&self.fonts[f].name).is_some()
    }

    fn display_font(&mut self, f: u32) -> DisplaySource {
        let caches = &mut self.pdf.caches;
        let (cache, i) = match (f as usize).checked_sub(FIRST_STRETCHED) {
            None => (&mut caches.display_fonts, f as usize),
            Some(i) => (&mut caches.display_stretched_fonts, i),
        };
        if cache.len() <= i {
            cache.resize(i + 1, None);
        }
        if let Some(d) = &cache[i] {
            return d.clone();
        }
        let (base, expand) = self.auto_expanded_from(f as usize).unwrap_or((f as usize, 0));
        let resolved = self.resolve_display_font(base, expand);
        let caches = &mut self.pdf.caches;
        match (f as usize).checked_sub(FIRST_STRETCHED) {
            None => caches.display_fonts[i] = Some(resolved.clone()),
            Some(_) => caches.display_stretched_fonts[i] = Some(resolved.clone()),
        }
        resolved
    }

    fn resolve_display_font(&mut self, f: usize, expand: i32) -> DisplaySource {
        if let Some(letterspace) = self.fonts[f].letterspace {
            let inner = self.resolve_display_font(letterspace.base, expand);
            return DisplaySource { font: inner.font, shift: inner.shift + letterspace.shift };
        }
        let name = self.fonts[f].name.clone();
        let size = self.fonts[f].size;
        let font = match self.display.as_deref_mut() {
            None => DisplayFont::None,
            Some(d) => {
                if d.store.virtual_font(&name).is_some() {
                    DisplayFont::Virtual { name, size, expand }
                } else {
                    let native = match self.pdf.map_overrides.get(&name) {
                        Some(entry) => entry.as_ref().and_then(|entry| d.store.native_as(&name, entry)),
                        None => d.store.native(&name),
                    };
                    match native {
                        Some(native) => {
                            DisplayFont::Native(d.store.expanded_instance(native.face, size, expand), native.glyphs)
                        }
                        None => DisplayFont::None,
                    }
                }
            }
        };
        DisplaySource { font, shift: 0 }
    }

    fn draw_char(&mut self, s: &mut Ship, f: u32, c: u32) {
        if s.canvas.is_none() {
            return;
        }
        let first = s.items();
        self.paint_char(s, f, c);
        s.give_span_to_items_from(first);
    }

    fn paint_char(&mut self, s: &mut Ship, f: u32, c: u32) {
        let ux = s.cur_h - s.origin_h;
        let uy = s.origin_v - s.cur_v;
        let DisplaySource { font, shift } = self.display_font(f);
        match font {
            DisplayFont::Native(font, glyphs) => {
                if let Some(Some(g)) = glyphs.get(c as usize)
                    && let (Some(canvas), Some(page)) = (s.canvas.as_mut(), s.page.as_mut())
                {
                    canvas.glyph(page, font, *g, ux + shift, uy);
                }
            }
            DisplayFont::Virtual { name, size, expand } => {
                let key = (f, c);
                if !self.pdf.caches.vf_items.contains_key(&key) {
                    let items = match self.display.as_deref_mut() {
                        Some(d) => {
                            let stream = self
                                .pdf
                                .caches
                                .vf_stream
                                .get_or_insert_with(|| d.converter.stream(25_400_000, 473_628_672, 1000));
                            d.converter.char_items(stream, &mut d.store, &name, size, expand, c)
                        }
                        None => Vec::new(),
                    };
                    self.pdf.caches.vf_items.insert(key, items);
                }
                let items = self.pdf.caches.vf_items[&key].clone();
                if let (Some(canvas), Some(page)) = (s.canvas.as_mut(), s.page.as_mut()) {
                    if items.iter().any(|item| matches!(item.kind, fastex_display::ItemKind::Placeholder { .. })) {
                        canvas.note(&fastex_display::without_outlines(&self.fonts[f as usize].name));
                    }
                    canvas.place(page, &items, ux + shift, uy);
                }
            }
            DisplayFont::None => {
                if let Some(info) = self.font_char(f, c)
                    && let (Some(canvas), Some(page)) = (s.canvas.as_mut(), s.page.as_mut())
                {
                    canvas.note(&fastex_display::without_outlines(&self.fonts[f as usize].name));
                    canvas.placeholder(page, ux, uy - info.depth, info.width, info.height + info.depth);
                }
            }
        }
    }

    fn map_entry(&mut self, f: u32) -> Option<fastex_font::map::MapEntry> {
        if let Some(m) = &self.pdf.font(f).map {
            return m.clone();
        }
        self.read_default_map();
        let name = self.fonts[f as usize].name.clone();
        let entry = match self.pdf.map_overrides.get(&name) {
            Some(e) => e.clone(),
            None if self.pdf.map_flushed => None,
            None => self.pdf.caches.font_store.get_or_insert_with(fastex_font::FontStore::new).map_entry(&name),
        };
        self.pdf.font(f).map = Some(entry.clone());
        entry
    }

    fn read_default_map(&mut self) {
        if self.pdf.map_read {
            return;
        }
        self.pdf.map_read = true;
        if self.pdf.map_flushed {
            return;
        }
        let path = self.fs.kpse.as_ref().and_then(|k| k.find("pdftex.map", fastex_kpse::Format::Map));
        match path {
            Some(p) => {
                self.print_raw("{");
                self.print_raw(&p.to_string_lossy());
                self.print_raw("}");
            }
            None => {
                self.pdf.cur_file_name = Some("pdftex.map".into());
                self.pdftex_warn("cannot open font map file");
                self.pdf.cur_file_name = None;
            }
        }
    }

    /// `\pdfmapfile` and `\pdfmapline`, which pdfTeX processes when they are executed.
    pub fn pdf_map_item(&mut self, file: bool, item: &str) {
        let mut s = item.strip_prefix(' ').unwrap_or(item);
        let mode = s.chars().next();
        match mode {
            Some('+' | '=' | '-') => s = &s[1..],
            _ => {
                if !self.pdf.map_read {
                    self.pdf.map_flushed = true;
                }
            }
        }
        s = s.strip_prefix(' ').unwrap_or(s);
        let s = if file { s.split(' ').next().unwrap_or("") } else { s };
        self.read_default_map();
        if s.is_empty() {
            return;
        }
        let lines: Vec<String> = if file {
            let path = self.fs.kpse.as_ref().and_then(|k| k.find(s, fastex_kpse::Format::Map));
            let path = path.filter(|_| self.trial.is_none());
            match path.and_then(|p| std::fs::read(&p).ok().map(|d| (p, d))) {
                Some((p, data)) => {
                    self.print_raw("{");
                    self.print_raw(&p.to_string_lossy());
                    self.print_raw("}");
                    String::from_utf8_lossy(&data).lines().map(str::to_string).collect()
                }
                None => {
                    self.pdf.cur_file_name = Some(s.to_string());
                    self.pdftex_warn("cannot open font map file");
                    self.pdf.cur_file_name = None;
                    Vec::new()
                }
            }
        } else {
            vec![s.to_string()]
        };
        for line in lines {
            if let Some(entry) = fastex_font::map::parse_map_line(&line) {
                let name = entry.tfm_name.clone();
                match mode {
                    Some('-') => {
                        self.pdf.map_overrides.insert(name, None);
                    }
                    Some('=') => {
                        self.pdf.map_overrides.insert(name, Some(entry));
                    }
                    _ => {
                        let known = self.pdf.map_overrides.contains_key(&name)
                            || (!self.pdf.map_flushed
                                && self
                                    .pdf
                                    .caches
                                    .font_store
                                    .get_or_insert_with(fastex_font::FontStore::new)
                                    .map_entry(&name)
                                    .is_some());
                        if !known {
                            self.pdf.map_overrides.insert(name, Some(entry));
                        }
                    }
                }
            }
        }
    }

    fn load_encoding(&mut self, name: &str) {
        if self.pdf.encodings.contains_key(name) {
            return;
        }
        let path = self.fs.kpse.as_ref().and_then(|k| k.find(name, fastex_kpse::Format::Enc));
        if let Some(p) = &path {
            self.print_raw("{");
            self.print_raw(&p.to_string_lossy());
            self.print_raw("}");
        }
        self.pdf.encodings.insert(name.to_string(), path.is_some());
    }

    /// `pdf_check_vf`: pdfTeX refuses font-level commands on virtual fonts.
    pub fn pdf_check_vf(&mut self, f: u32) -> R<()> {
        let name = self.fonts[f as usize].name.clone();
        let is_vf = self.fs.kpse.as_ref().and_then(|k| k.find(&name, fastex_kpse::Format::Vf)).is_some();
        if is_vf {
            return Err(self.pdf_error("font", "command cannot be used with virtual font"));
        }
        Ok(())
    }

    /// `pdf_init_font` when the font has no object yet.
    pub fn pdf_use_font_object(&mut self, f: u32) {
        if self.pdf.font(f).used {
            return;
        }
        let entry = self.map_entry(f);
        if entry.is_some() {
            let name = self.fonts[f as usize].name.clone();
            for k in self.pdf.objs.list(ObjType::Font) {
                let owner = self.pdf.objs.info_num(k) as u32;
                if self.fonts.loaded().get(owner as usize).is_some_and(|o| o.name == name)
                    && self.map_entry(owner) == entry
                {
                    let n = self.pdf.font(owner).num;
                    let num = if n < 0 { n } else { -(owner as i32) };
                    self.pdf_use_font(f, num);
                    return;
                }
            }
        }
        let k = self.pdf.objs.create(ObjType::Font, ObjKey::Num(f as i32));
        if let Some(enc) = entry.as_ref().and_then(|e| e.encoding_file.clone()) {
            self.load_encoding(&enc);
        }
        self.pdf_use_font(f, k);
    }

    fn pdf_use_font(&mut self, f: u32, num: i32) {
        let r = self.pdf.font(f);
        r.used = true;
        r.num = num;
        self.pdf.font_num[f as usize] = num;
        if self.int_par(codes::PDF_MOVE_CHARS_CODE) > 0 {
            self.reject_moving_chars();
        }
    }

    fn reject_moving_chars(&mut self) {
        self.pdf_warning("", "Primitive \\pdfmovechars is obsolete.", true, true);
        self.set_int(codes::PDF_MOVE_CHARS_CODE, 0);
    }

    fn draw_with_stretched_font(&mut self, f: u32) {
        let moves_chars = self.int_par(codes::PDF_MOVE_CHARS_CODE) > 0;
        if moves_chars {
            self.font_order_is_used();
        }
        if !self.pdf.stretched_fonts_drawn.contains(&f) {
            Rc::make_mut(&mut self.pdf.stretched_fonts_drawn).insert(f);
            if moves_chars {
                self.reject_moving_chars();
            }
        }
    }

    /// A hash of the order in which the run has made its fonts and of which stretched ones
    /// it has drawn.
    pub(crate) fn font_order_hash(&self) -> H128 {
        let drawn = self.pdf.stretched_fonts_drawn.iter().fold(H128::default(), |h, &f| h ^ h2(f as u64, 0));
        self.st.fonts_made.order_hash() ^ drawn
    }

    pub(crate) fn font_has_object(&mut self, f: u32) -> bool {
        self.pdf.font(f).used
    }

    /// `pdf_mark_char`. Of the characters marked, pdfTeX's log shows only whether the font
    /// that provides the font file has any of them.
    pub(crate) fn mark_char(&mut self, f: u32, c: u32) {
        if !self.pdf.font(f).shows_chars {
            let owner = self.pdf.font_owner(f);
            let (first, last) = self.font_char_range(owner);
            self.pdf.font(f).shows_chars = (first..=last.min(255)).contains(&c);
        }
    }

    fn output_char(&mut self, s: &mut Ship, f: u32, c: u32) -> R<()> {
        let drawn = self.font_drawn(f as usize) as u32;
        let is_vf = matches!(self.display_font(drawn).font, DisplayFont::Virtual { .. });
        if !is_vf {
            if !s.doing_text {
                self.pdf_begin_text(s);
            }
            self.pdf_use_font_object(drawn);
            self.mark_char(drawn, c);
            if self.auto_expanded_from(f as usize).is_some() {
                self.draw_with_stretched_font(f);
                if self.map_entry(drawn).is_none() && !self.is_virtual_font(drawn as usize) {
                    return Err(self.pdf_error("font expansion", "auto expansion is only possible with scalable fonts"));
                }
            }
        }
        self.draw_char(s, f, c);
        Ok(())
    }

    fn pdf_set_rule(&mut self, s: &mut Ship, x: i32, y: i32, w: i32, h: i32) {
        self.pdf_end_text(s);
        let first = s.items();
        let Some(canvas) = s.canvas.as_mut() else { return };
        let page = s.page.as_mut().unwrap();
        let min = self.pdf.min_bp_val;
        let dd = self.pdf.fixed_decimal_digits + 2;
        let temp = |tx: i32, ty: i32| -> (i32, i32) {
            if (tx - s.origin_h).abs() >= min || (ty - s.origin_v).abs() >= min {
                (
                    divide_scaled(tx - s.origin_h, ONE_HUNDRED_BP, dd).1,
                    divide_scaled(s.origin_v - ty, ONE_HUNDRED_BP, dd).1,
                )
            } else {
                (0, 0)
            }
        };
        if h <= ONE_BP {
            let (ux, uy) = temp(x, y - (h + 1) / 2);
            canvas.rule(page, ux, uy - h / 2, w, h, true);
        } else if w <= ONE_BP {
            let (ux, uy) = temp(x + (w + 1) / 2, y);
            canvas.rule(page, ux - w / 2, uy, w, h, true);
        } else {
            let (ux, uy) = temp(x, y);
            canvas.rule(page, ux, uy, w, h, false);
        }
        s.give_span_to_items_from(first);
    }

    fn pdf_hlist_out(&mut self, s: &mut Ship, this_box: &Rc<BoxNode>) -> R<()> {
        let mut cur_g = 0i32;
        let mut cur_glue = 0.0f64;
        let (g_order, g_sign) = (this_box.glue_order, this_box.glue_sign);
        s.cur_s += 1;
        let base_line = s.cur_v;
        s.lr.push(BEFORE);
        let left_edge = s.cur_h;
        let running: Vec<usize> = (0..self.pdf.link_stack.len())
            .filter(|&i| self.pdf.link_stack[i].nesting == s.cur_s && self.pdf.gen_running_link)
            .collect();
        for i in running {
            self.append_link(s, this_box, left_edge, base_line, i);
        }
        for p in &this_box.list {
            let mut rule: Option<(i32, i32, i32)> = None;
            match p {
                Node::Char { font, c, span } => {
                    s.span = *span;
                    self.hlist_char(s, *font, *c)?
                }
                Node::Ligature(l) => {
                    s.span = l.span;
                    self.hlist_char(s, l.font, l.c)?
                }
                Node::Box(b) => {
                    if b.list.is_empty() {
                        s.cur_h += b.width;
                    } else {
                        s.cur_v = base_line + b.shift;
                        let edge = s.cur_h + b.width;
                        match b.kind {
                            BoxKind::V => self.pdf_vlist_out(s, b)?,
                            BoxKind::H => self.pdf_hlist_out(s, b)?,
                        }
                        s.cur_h = edge;
                        s.cur_v = base_line;
                    }
                }
                Node::Rule { width, height, depth, span } => {
                    s.span = *span;
                    rule = Some((*height, *depth, *width))
                }
                Node::Whatsit(w) => self.pdf_out_what(s, w, this_box, left_edge, base_line, true)?,
                Node::Glue(g) => {
                    let spec = &g.spec;
                    let mut rule_wd = spec.width - cur_g;
                    if g_sign != NORMAL {
                        if g_sign == STRETCHING {
                            if spec.stretch_order == g_order {
                                cur_glue += spec.stretch as f64;
                                cur_g = tex_round((this_box.glue_set * cur_glue).clamp(-BILLION, BILLION));
                            }
                        } else if spec.shrink_order == g_order {
                            cur_glue -= spec.shrink as f64;
                            cur_g = tex_round((this_box.glue_set * cur_glue).clamp(-BILLION, BILLION));
                        }
                    }
                    rule_wd += cur_g;
                    match (g.subtype >= A_LEADERS).then_some(g.leader.as_deref()).flatten() {
                        Some(Node::Rule { height, depth, span, .. }) => {
                            s.span = *span;
                            rule = Some((*height, *depth, rule_wd))
                        }
                        Some(Node::Box(leader)) if leader.width > 0 && rule_wd > 0 => {
                            let leader_wd = leader.width;
                            let rule_wd = rule_wd + 10;
                            let edge = s.cur_h + rule_wd;
                            let mut lx = 0;
                            if g.subtype == A_LEADERS {
                                let save_h = s.cur_h;
                                s.cur_h = left_edge + leader_wd * ((s.cur_h - left_edge) / leader_wd);
                                if s.cur_h < save_h {
                                    s.cur_h += leader_wd;
                                }
                            } else {
                                let lq = rule_wd / leader_wd;
                                let lr = rule_wd % leader_wd;
                                if g.subtype == C_LEADERS {
                                    s.cur_h += lr / 2;
                                } else {
                                    lx = lr / (lq + 1);
                                    s.cur_h += (lr - (lq - 1) * lx) / 2;
                                }
                            }
                            while s.cur_h + leader_wd <= edge {
                                s.cur_v = base_line + leader.shift;
                                let save_h = s.cur_h;
                                let outer = s.doing_leaders;
                                s.doing_leaders = true;
                                match leader.kind {
                                    BoxKind::V => self.pdf_vlist_out(s, leader)?,
                                    BoxKind::H => self.pdf_hlist_out(s, leader)?,
                                }
                                s.doing_leaders = outer;
                                s.cur_v = base_line;
                                s.cur_h = save_h + leader_wd + lx;
                            }
                            s.cur_h = edge - 10;
                        }
                        _ => s.cur_h += rule_wd,
                    }
                }
                Node::Kern { width, .. } | Node::MarginKern { width, .. } => s.cur_h += width,
                Node::Math { width, subtype } => {
                    if subtype % 2 == 1 {
                        if s.lr.last() == Some(&end_lr_type(*subtype)) {
                            s.lr.pop();
                        } else if *subtype as u32 > codes::L_CODE {
                            s.lr_problems += 1;
                        }
                    } else {
                        s.lr.push(end_lr_type(*subtype));
                        if *subtype as u32 / codes::R_CODE != 0 {
                            const REVERSAL: &str = "fastex does not reverse right-to-left text at shipout yet";
                            self.record_unsupported(REVERSAL.to_string());
                            self.print_err(REVERSAL);
                            self.help(&["TeXXeT's \\beginR segments are shipped out left to right; this page differs from pdfTeX's."]);
                            self.error()?;
                        }
                    }
                    s.cur_h += width;
                }
                _ => {}
            }
            if let Some((mut rule_ht, mut rule_dp, rule_wd)) = rule {
                if rule_ht == NULL_FLAG {
                    rule_ht = this_box.height;
                }
                if rule_dp == NULL_FLAG {
                    rule_dp = this_box.depth;
                }
                rule_ht += rule_dp;
                if rule_ht > 0 && rule_wd > 0 {
                    s.cur_v = base_line + rule_dp;
                    let (h, v) = (s.cur_h, s.cur_v);
                    self.pdf_set_rule(s, h, v, rule_wd, rule_ht);
                    s.cur_v = base_line;
                }
                s.cur_h += rule_wd;
            }
        }
        while let Some(&top) = s.lr.last() {
            if top == BEFORE {
                break;
            }
            if top as u32 > codes::L_CODE {
                s.lr_problems += 10000;
            }
            s.lr.pop();
        }
        s.lr.pop();
        s.cur_s -= 1;
        Ok(())
    }

    fn hlist_char(&mut self, s: &mut Ship, f: u32, c: u32) -> R<()> {
        match self.font_char(f, c) {
            Some(info) => {
                self.output_char(s, f, c)?;
                s.cur_h += info.width;
            }
            None => self.char_warning(f, c),
        }
        Ok(())
    }

    fn pdf_vlist_out(&mut self, s: &mut Ship, this_box: &Rc<BoxNode>) -> R<()> {
        let mut cur_g = 0i32;
        let mut cur_glue = 0.0f64;
        let (g_order, g_sign) = (this_box.glue_order, this_box.glue_sign);
        s.cur_s += 1;
        let left_edge = s.cur_h;
        s.cur_v -= this_box.height;
        let top_edge = s.cur_v;
        if let Some(t) = self.pdf.thread.clone()
            && t.last.is_some()
            && t.dims.depth == NULL_FLAG
            && t.level == s.cur_s
        {
            self.append_bead(s, this_box, left_edge, top_edge + this_box.height, &t.dims, true);
        }
        for (i, p) in this_box.list.iter().enumerate() {
            let mut rule: Option<(i32, i32, i32)> = None;
            match p {
                Node::Char { .. } => return Err(self.confusion("pdfvlistout")),
                Node::Box(b) => {
                    if b.list.is_empty() {
                        s.cur_v += b.height + b.depth;
                    } else {
                        s.cur_v += b.height;
                        let save_v = s.cur_v;
                        s.cur_h = left_edge + b.shift;
                        match b.kind {
                            BoxKind::V => self.pdf_vlist_out(s, b)?,
                            BoxKind::H => self.pdf_hlist_out(s, b)?,
                        }
                        s.cur_v = save_v + b.depth;
                        s.cur_h = left_edge;
                    }
                }
                Node::Rule { width, height, depth, span } => {
                    s.span = *span;
                    rule = Some((*height, *depth, *width))
                }
                Node::Whatsit(w) => {
                    if let Whatsit::Pdf(PdfNode::SnapYComp(ratio)) = &**w {
                        self.do_snapy_comp(s, this_box, i, *ratio);
                    } else {
                        self.pdf_out_what(s, w, this_box, left_edge, top_edge + this_box.height, false)?;
                    }
                }
                Node::Glue(g) => {
                    let spec = &g.spec;
                    let mut rule_ht = spec.width - cur_g;
                    if g_sign != NORMAL {
                        if g_sign == STRETCHING {
                            if spec.stretch_order == g_order {
                                cur_glue += spec.stretch as f64;
                                cur_g = tex_round((this_box.glue_set * cur_glue).clamp(-BILLION, BILLION));
                            }
                        } else if spec.shrink_order == g_order {
                            cur_glue -= spec.shrink as f64;
                            cur_g = tex_round((this_box.glue_set * cur_glue).clamp(-BILLION, BILLION));
                        }
                    }
                    rule_ht += cur_g;
                    match (g.subtype >= A_LEADERS).then_some(g.leader.as_deref()).flatten() {
                        Some(Node::Rule { width, span, .. }) => {
                            s.span = *span;
                            rule = Some((rule_ht, 0, *width))
                        }
                        Some(Node::Box(leader)) if leader.height + leader.depth > 0 && rule_ht > 0 => {
                            let leader_ht = leader.height + leader.depth;
                            let rule_ht = rule_ht + 10;
                            let edge = s.cur_v + rule_ht;
                            let mut lx = 0;
                            if g.subtype == A_LEADERS {
                                let save_v = s.cur_v;
                                s.cur_v = top_edge + leader_ht * ((s.cur_v - top_edge) / leader_ht);
                                if s.cur_v < save_v {
                                    s.cur_v += leader_ht;
                                }
                            } else {
                                let lq = rule_ht / leader_ht;
                                let lr = rule_ht % leader_ht;
                                if g.subtype == C_LEADERS {
                                    s.cur_v += lr / 2;
                                } else {
                                    lx = lr / (lq + 1);
                                    s.cur_v += (lr - (lq - 1) * lx) / 2;
                                }
                            }
                            while s.cur_v + leader_ht <= edge {
                                s.cur_h = left_edge + leader.shift;
                                s.cur_v += leader.height;
                                let save_v = s.cur_v;
                                let outer = s.doing_leaders;
                                s.doing_leaders = true;
                                match leader.kind {
                                    BoxKind::V => self.pdf_vlist_out(s, leader)?,
                                    BoxKind::H => self.pdf_hlist_out(s, leader)?,
                                }
                                s.doing_leaders = outer;
                                s.cur_h = left_edge;
                                s.cur_v = save_v - leader.height + leader_ht + lx;
                            }
                            s.cur_v = edge - 10;
                        }
                        _ => s.cur_v += rule_ht,
                    }
                }
                Node::Kern { width, .. } => s.cur_v += width,
                _ => {}
            }
            if let Some((rule_ht, rule_dp, mut rule_wd)) = rule {
                if rule_wd == NULL_FLAG {
                    rule_wd = this_box.width;
                }
                let rule_ht = rule_ht + rule_dp;
                s.cur_v += rule_ht;
                if rule_ht > 0 && rule_wd > 0 {
                    let (h, v) = (s.cur_h, s.cur_v);
                    self.pdf_set_rule(s, h, v, rule_wd, rule_ht);
                    s.cur_h = left_edge;
                }
            }
        }
        s.cur_s -= 1;
        Ok(())
    }

    fn do_snapy_comp(&mut self, s: &mut Ship, this_box: &Rc<BoxNode>, at: usize, ratio: i32) {
        let _ = (s, this_box, at, ratio);
    }

    fn pdf_out_what(
        &mut self,
        s: &mut Ship,
        w: &Whatsit,
        this_box: &Rc<BoxNode>,
        x: i32,
        y: i32,
        hlist: bool,
    ) -> R<()> {
        let p = match w {
            Whatsit::Pdf(p) => p,
            Whatsit::Special { toks } | Whatsit::LateSpecial { toks } => {
                let late = matches!(w, Whatsit::LateSpecial { .. });
                let text = if late {
                    let expanded = self.expand_write_tokens(toks)?;
                    let ns = self.begin_new_string();
                    self.token_show(&expanded);
                    self.end_new_string(ns)
                } else {
                    self.tokens_to_string(toks)
                };
                self.literal(s, &text, SCAN_SPECIAL, true);
                return Ok(());
            }
            other => return self.out_what_common(other, s.doing_leaders),
        };
        match p {
            PdfNode::Literal { late, mode, toks } => {
                let text = if *late {
                    let expanded = self.expand_write_tokens(toks)?;
                    let ns = self.begin_new_string();
                    self.token_show(&expanded);
                    self.end_new_string(ns)
                } else {
                    self.tokens_to_string(toks)
                };
                self.literal(s, &text, *mode, false);
            }
            PdfNode::ColorStack { stack, cmd, toks } => self.out_colorstack(s, *stack, *cmd, toks),
            PdfNode::SetMatrix(t) => self.out_setmatrix(s, t)?,
            PdfNode::Save => {
                let used = self.pdf.matrix_stack.len();
                self.pdf.pos_stack.push((s.cur_h, s.cur_v, used));
                self.literal_str(s, "q", SET_ORIGIN);
            }
            PdfNode::Restore => {
                match self.pdf.pos_stack.pop() {
                    None => self.pdftex_warn("\\pdfrestore: missing \\pdfsave"),
                    Some((h, v, m)) => {
                        let (dh, dv) = (s.cur_h - h, s.cur_v - v);
                        if dh != 0 || dv != 0 {
                            self.pdftex_warn(&format!("Misplaced \\pdfrestore by ({}sp, {}sp)", dh as u32, dv as u32));
                        }
                        if self.pdf.page_mode {
                            self.pdf.matrix_stack.truncate(m);
                        }
                    }
                }
                self.literal_str(s, "Q", SET_ORIGIN);
            }
            PdfNode::RefObj(n) => {
                if !s.obj_list.contains(n) {
                    s.obj_list.push(*n);
                }
            }
            PdfNode::RefXForm { obj, dims } => {
                let (save_h, save_v) = (s.cur_h, s.cur_v);
                if hlist {
                    s.cur_v = y;
                } else {
                    s.cur_v += dims.height;
                    s.cur_h = x;
                }
                let after_v = s.cur_v;
                self.out_form(s, *obj);
                if hlist {
                    s.cur_h = save_h + dims.width;
                    s.cur_v = y;
                } else {
                    s.cur_v = after_v + dims.depth;
                    s.cur_h = x;
                }
                let _ = save_v;
            }
            PdfNode::RefXImage { obj, dims } => {
                let save_h = s.cur_h;
                if hlist {
                    s.cur_v = y + dims.depth;
                } else {
                    s.cur_v += dims.height + dims.depth;
                    s.cur_h = x;
                }
                let after_v = s.cur_v;
                self.out_image(s, *obj, dims)?;
                if hlist {
                    s.cur_h = save_h + dims.width;
                    s.cur_v = y;
                } else {
                    s.cur_v = after_v;
                    s.cur_h = x;
                }
            }
            PdfNode::Annot { obj, dims, toks } => {
                if !s.shipping_page {
                    return Err(self.pdf_error("ext4", "annotations cannot be inside an XForm"));
                }
                if s.doing_leaders {
                    return Ok(());
                }
                let mut k = *obj;
                if self.pdf.objs.is_scheduled(k) {
                    k = self.pdf.objs.new_objnum();
                }
                let r = self.set_rect_dimens(s, this_box, x, y, dims, 0);
                self.pdf.objs.mark_set(k);
                s.annot_list.push(k);
                self.pdf.objs.schedule(k);
                let text = self.string_of(toks);
                let border = annotation::is_link(text.as_bytes()).then(|| annotation::link_border(text.as_bytes()));
                s.marks.annotations.push(Mark {
                    border: border.flatten(),
                    kind: MarkKind::Annot(text),
                    objnum: k,
                    left: r.0,
                    top: r.1,
                    right: r.2,
                    bottom: r.3,
                });
            }
            PdfNode::StartLink { obj, dims, attr, action } => {
                if !hlist {
                    return Err(self.pdf_error("ext4", "\\pdfstartlink ended up in vlist"));
                }
                if !s.shipping_page {
                    return Err(self.pdf_error("ext4", "link annotations cannot be inside an XForm"));
                }
                let mut k = *obj;
                if self.pdf.objs.is_scheduled(k) {
                    k = self.pdf.objs.new_objnum();
                }
                if self.pdf.link_stack.len() >= PDF_MAX_LINK_LEVEL {
                    return Err(self.overflow("pdf link stack size", PDF_MAX_LINK_LEVEL));
                }
                let margin = self.dimen(codes::PDF_LINK_MARGIN_CODE);
                let r = self.set_rect_dimens(s, this_box, x, y, dims, margin);
                self.pdf.objs.mark_set(k);
                s.link_list.push(k);
                self.pdf.objs.schedule(k);
                let mark = self.link_mark(s, k, r, attr, action);
                self.pdf.link_stack.push(LinkLevel {
                    nesting: s.cur_s,
                    node: (dims.clone(), k, attr.clone(), action.clone()),
                    mark,
                });
                self.write_action(action);
            }
            PdfNode::EndLink => {
                if !hlist {
                    return Err(self.pdf_error("ext4", "\\pdfendlink ended up in vlist"));
                }
                self.end_link(s)?;
            }
            PdfNode::Dest { struct_obj, id, kind, dims, .. } => {
                if !s.shipping_page {
                    return Err(self.pdf_error("ext4", "destinations cannot be inside an XForm"));
                }
                if s.doing_leaders {
                    return Ok(());
                }
                let typ = if struct_obj.is_none() { ObjType::Dest } else { ObjType::StructDest };
                let key = self.obj_key(id);
                let k = self.pdf.objs.get(typ, key);
                if self.pdf.objs.dest_set(k) {
                    self.warn_dest_dup(id, "ext4", "has been already used, duplicate ignored");
                    return Ok(());
                }
                self.pdf.objs.mark_set(k);
                s.dest_list.push(k);
                let margin = self.dimen(codes::PDF_DEST_MARGIN_CODE);
                let r = if *kind == DEST_FITR
                    || !self.pdf.matrix_stack.is_empty() && *kind != DEST_FIT && *kind != DEST_FITB
                {
                    self.set_rect_dimens(s, this_box, x, y, dims, margin)
                } else {
                    (s.cur_h, s.cur_v, s.cur_h, s.cur_v)
                };
                let name = match id {
                    Ident::Name(t) => self.string_of(t),
                    Ident::Num(n) => format!("num {n}"),
                };
                s.marks.annotations.push(Mark {
                    border: None,
                    kind: MarkKind::Dest(name),
                    objnum: k,
                    left: r.0,
                    top: r.1,
                    right: r.2,
                    bottom: r.3,
                });
            }
            PdfNode::Thread { start, dims, id, .. } => {
                if hlist && *start {
                    return Err(self.pdf_error("ext4", "\\pdfstartthread ended up in hlist"));
                }
                if !s.shipping_page {
                    return Err(self.pdf_error("ext4", "threads cannot be inside an XForm"));
                }
                if s.doing_leaders {
                    return Ok(());
                }
                if *start {
                    self.pdf.thread =
                        Some(ThreadState { dims: dims.clone(), id: id.clone(), level: s.cur_s, last: None });
                }
                let key = self.obj_key(id);
                let k = self.pdf.objs.get(ObjType::Thread, key);
                self.pdf.objs.mark_set(k);
                self.append_bead(s, this_box, x, y, dims, false);
            }
            PdfNode::EndThread => {
                if hlist {
                    return Err(self.pdf_error("ext4", "\\pdfendthread ended up in hlist"));
                }
                let level = self.pdf.thread.as_ref().map_or(0, |t| t.level);
                if level != s.cur_s {
                    return Err(self.pdf_error(
                        "ext4",
                        "\\pdfendthread ended up in different nesting level than \\pdfstartthread",
                    ));
                }
                if let Some(t) = self.pdf.thread.take()
                    && t.dims.depth == NULL_FLAG
                    && let Some(i) = t.last
                {
                    let margin = self.dimen(codes::PDF_THREAD_MARGIN_CODE);
                    if let Some(m) = s.marks.annotations.get_mut(i) {
                        m.bottom = s.cur_v + margin;
                    }
                }
            }
            PdfNode::SavePos => {
                self.pdf.last_x_pos = s.cur_h;
                self.pdf.last_y_pos = if s.shipping_page { s.page_height - s.cur_v } else { s.form_height - s.cur_v };
            }
            PdfNode::SnapRefPoint | PdfNode::SnapY { .. } | PdfNode::SnapYComp(_) => {}
            PdfNode::InterwordSpaceOn | PdfNode::InterwordSpaceOff | PdfNode::FakeSpace => {}
            PdfNode::RunningLinkOff => self.pdf.gen_running_link = false,
            PdfNode::RunningLinkOn => self.pdf.gen_running_link = true,
        }
        Ok(())
    }

    fn string_of(&mut self, t: &TokList) -> String {
        self.tokens_to_string(t).iter().filter_map(|&c| char::from_u32(c)).collect()
    }

    fn link_mark(
        &mut self,
        s: &mut Ship,
        k: i32,
        r: (i32, i32, i32, i32),
        attr: &Option<TokList>,
        action: &Rc<Action>,
    ) -> usize {
        let attr = attr.as_ref().map(|a| self.string_of(a));
        let mut entries = attr.clone().unwrap_or_default();
        let action = match (&action.kind, &action.user, &action.id) {
            (ActionKind::User, Some(u), _) => {
                let user = self.string_of(u);
                entries.push(' ');
                entries.push_str(&user);
                user
            }
            (_, _, Some(Ident::Name(t))) => format!("goto name {}", self.string_of(t)),
            (_, _, Some(Ident::Num(n))) => format!("goto num {n}"),
            _ => String::new(),
        };
        s.marks.annotations.push(Mark {
            border: annotation::link_border(entries.as_bytes()),
            kind: MarkKind::Link { attr, action },
            objnum: k,
            left: r.0,
            top: r.1,
            right: r.2,
            bottom: r.3,
        });
        s.marks.annotations.len() - 1
    }

    fn append_link(&mut self, s: &mut Ship, parent: &BoxNode, x: i32, y: i32, i: usize) {
        let (dims, _, attr, action) = self.pdf.link_stack[i].node.clone();
        let margin = self.dimen(codes::PDF_LINK_MARGIN_CODE);
        let r = self.set_rect_dimens(s, parent, x, y, &dims, margin);
        let k = self.pdf.objs.new_objnum();
        s.link_list.push(k);
        let mark = self.link_mark(s, k, r, &attr, &action);
        self.pdf.link_stack[i].mark = mark;
    }

    fn end_link(&mut self, s: &mut Ship) -> R<()> {
        let Some(top) = self.pdf.link_stack.last() else {
            return Err(self.pdf_error("ext4", "pdf_link_stack empty, \\pdfendlink used without \\pdfstartlink?"));
        };
        if top.nesting != s.cur_s {
            self.pdf_warning("", "\\pdfendlink ended up in different nesting level than \\pdfstartlink", true, true);
        }
        let top = self.pdf.link_stack.pop().unwrap();
        if top.node.0.width == NULL_FLAG {
            let margin = self.dimen(codes::PDF_LINK_MARGIN_CODE);
            if s.shipping_page && !self.pdf.matrix_stack.is_empty() {
                let (llx, lly, _, ury) = self.pdf.last_rect;
                let (l, b, r, t) = self.matrix_transform_rect(llx, lly, s.cur_h + margin, ury);
                if let Some(m) = s.marks.annotations.get_mut(top.mark) {
                    m.left = l - margin;
                    m.top = s.page_height - t - margin;
                    m.right = r + margin;
                    m.bottom = s.page_height - b + margin;
                }
            } else if let Some(m) = s.marks.annotations.get_mut(top.mark) {
                m.right = s.cur_h + margin;
            }
        }
        Ok(())
    }

    fn append_bead(&mut self, s: &mut Ship, parent: &BoxNode, x: i32, y: i32, dims: &Dims, continued: bool) {
        if !s.shipping_page {
            return;
        }
        let margin = self.dimen(codes::PDF_THREAD_MARGIN_CODE);
        let r = self.set_rect_dimens(s, parent, x, y, dims, margin);
        if let Some(t) = self.pdf.thread.clone() {
            let key = self.obj_key(&t.id);
            let k = self.pdf.objs.get(ObjType::Thread, key);
            self.pdf.objs.mark_set(k);
        }
        let _ = continued;
        self.pdf.objs.new_objnum();
        self.pdf.mem_ptr += crate::pdfobj::PDFMEM_BEAD_SIZE;
        s.bead_count += 1;
        s.marks.annotations.push(Mark {
            border: None,
            kind: MarkKind::Thread,
            objnum: 0,
            left: r.0,
            top: r.1,
            right: r.2,
            bottom: r.3,
        });
        if let Some(t) = self.pdf.thread.as_mut() {
            t.last = Some(s.marks.annotations.len() - 1);
        }
    }

    fn out_form(&mut self, s: &mut Ship, obj: i32) {
        self.pdf_end_text(s);
        if !s.xform_list.contains(&obj) {
            s.xform_list.push(obj);
        }
        let depth = self.pdf.objs.xform_dims(obj).depth;
        s.cur_v += depth;
        if let (Some(canvas), Some(page)) = (s.canvas.as_mut(), s.page.as_mut()) {
            let dims = self.pdf.objs.xform_dims(obj);
            let height = dims.height + dims.depth;
            let (x, y) = (s.cur_h - s.origin_h, s.origin_v - s.cur_v);
            let group = Group { width: 0, height, items: Vec::new(), transparency_group: false };
            page.groups.push(group);
            let placeholder = fastex_display::GroupIndex(page.groups.len() as u32 - 1);
            canvas.save();
            canvas.clip_to(page, x, y, dims.width, height);
            canvas.group(page, placeholder, x, y);
            canvas.restore();
            page.groups.pop();
            if let Some(last) = page.items.last_mut()
                && let fastex_display::ItemKind::Group { group, .. } = &mut last.kind
            {
                *group = fastex_display::GroupIndex(PENDING_FORM + obj as u32);
            }
        }
    }

    fn out_image(&mut self, s: &mut Ship, obj: i32, dims: &Dims) -> R<()> {
        self.pdf_end_text(s);
        if !s.ximage_list.contains(&obj) {
            s.ximage_list.push(obj);
        }
        let Some((img, attr)) = self.pdf.objs.ximage(obj).map(|x| (x.info.clone(), x.attr.clone())) else {
            return Ok(());
        };
        let entries = attr.map(|attr| self.dictionary_entries(&attr)).unwrap_or_default();
        if img.format == fastex_display::graphics::ImageFormat::Pdf {
            if img.has_group && self.pdf.page_group_val == 0 {
                self.pdf.page_group_val = self.pdf.objs.new_objnum();
            }
        } else if img.format == fastex_display::graphics::ImageFormat::Png
            && img.has_alpha
            && self.pdf.page_group_val == 0
        {
            self.pdf.page_group_val = self.pdf.transparent_page_group;
        }
        if let (Some(canvas), Some(page)) = (s.canvas.as_mut(), s.page.as_mut()) {
            let part = (img.format == fastex_display::graphics::ImageFormat::Pdf).then(|| {
                let sideways = img.rotate == 90 || img.rotate == 270;
                let (width, height) = if sideways { (img.height, img.width) } else { (img.width, img.height) };
                PdfPart { page: img.page as u32, left: img.left, top: img.top, width, height }
            });
            let reference = ImageRef { path: img.path.clone(), format: img.format, part };
            canvas.save();
            let (x, y) = (s.cur_h - s.origin_h, s.origin_v - s.cur_v);
            canvas.begin_xobject(&entries);
            canvas.image(page, reference, x, y, dims.width, dims.height + dims.depth);
            canvas.end_xobject();
            canvas.restore();
        }
        Ok(())
    }

    pub(crate) fn pdf_write_obj(&mut self, k: i32) -> R<()> {
        let Some(raw) = self.pdf.objs.raw(k).cloned() else { return Ok(()) };
        if let Some(d) = self.display.as_deref_mut() {
            d.pdf_objects.push((k, Written::Raw(Rc::new(raw.clone()))));
        }
        let level = if raw.is_stream { 0 } else { 1 };
        self.check_pdfversion()?;
        self.pdf.objs.begin_obj(k, level);
        if raw.is_file {
            let name = raw.data.as_ref().map(|t| self.string_of(t)).unwrap_or_default();
            match self.fs.find(&name).filter(|f| self.fs.read(f).is_some()) {
                None => {
                    self.print_nl("! ");
                    self.print_raw(&name);
                    self.print_raw(" not found.");
                    return Err(self.pdf_error("ext5", "cannot open file for embedding"));
                }
                Some(_) => {
                    self.print_raw("<<");
                    self.print_raw(&name);
                    self.print_raw(">>");
                }
            }
        }
        self.pdf.objs.end_obj();
        self.pdf.objs.clobber_raw(k);
        Ok(())
    }

    pub(crate) fn pdf_write_image(&mut self, k: i32) -> R<()> {
        self.check_pdfversion()?;
        self.pdf.objs.begin_obj(k, 0);
        let Some(img) = self.pdf.objs.ximage(k).map(|x| x.info.clone()) else { return Ok(()) };
        if self.pdf.fixed_draftmode != 0 {
            return Ok(());
        }
        self.pdf.cur_file_name = Some(img.name.clone());
        self.print_raw(" <");
        self.print_raw(&img.name);
        use fastex_display::graphics::ImageFormat;
        let (major, minor) = (self.pdf.fixed_major, self.pdf.fixed_minor);
        let v14 = major > 1 || minor >= 4;
        if img.format == ImageFormat::Png {
            let hicolor = if major == 1 && minor < 5 { 0 } else { self.pdf.fixed_image_hicolor };
            let mut copy = img.png_copyable
                && (major > 1 || minor > 1)
                && self.pdf.fixed_image_apply_gamma == 0
                && !img.png_gamma_chunk;
            if img.color_depth == 16 && hicolor == 0 {
                copy = false;
            }
            if copy {
                self.print_raw(" (PNG copy)");
            } else if (img.palette && !img.png_trns) || ((img.has_alpha || img.png_trns) && v14) {
                self.pdf.objs.create(ObjType::Others, ObjKey::Num(0));
            }
        } else if img.format == ImageFormat::Pdf {
            use crate::image::PdfWrite;
            for step in &img.pdf_write {
                match step {
                    PdfWrite::Print(m) => self.print_raw(m),
                    PdfWrite::Warn(m) => self.pdftex_warn(m),
                    PdfWrite::Fail(m) => return Err(self.pdftex_fail(m)),
                    PdfWrite::PageGroup { is_dict } => {
                        if self.pdf.page_group_val == 0 {
                            if self.int_par(codes::PDF_SUPPRESS_WARNING_PAGE_GROUP_CODE) == 0 {
                                self.pdftex_warn(
                                    "PDF inclusion: multiple pdfs with page group included in a single page",
                                );
                            }
                        } else if !is_dict {
                            return Err(self.pdftex_fail("PDF inclusion: /Group dict missing"));
                        }
                    }
                    PdfWrite::ReplaceFont(base) => {
                        if self.int_par(codes::PDF_INCLUSION_COPY_FONT_CODE) <= 0 {
                            self.replace_included_font(base);
                        }
                    }
                }
            }
        }
        self.print_raw(">");
        self.pdf.cur_file_name = None;
        Ok(())
    }

    fn out_what_common(&mut self, w: &Whatsit, doing_leaders: bool) -> R<()> {
        match w {
            Whatsit::Open { stream, name } => {
                if !doing_leaders {
                    let j = *stream as usize;
                    self.close_write(j);
                    if j < 16 {
                        self.open_write(j, name);
                    }
                }
            }
            Whatsit::Write { stream, toks, span } => {
                if !doing_leaders {
                    let site = self.spans.get(*span).unwrap_or_default();
                    self.write_out(*stream, toks, site)?;
                }
            }
            Whatsit::Close { stream } if !doing_leaders => {
                self.close_write(*stream as usize);
            }
            _ => {}
        }
        Ok(())
    }

    /// `read_image` and the warnings and failures it can raise.
    pub(crate) fn read_image(
        &mut self,
        name: &str,
        page: i32,
        named: Option<Vec<u32>>,
        _colorspace: i32,
        pagebox: i32,
        attr: Option<TokList>,
    ) -> R<(crate::image::ImageInfo, Option<TokList>)> {
        let found = self.find_image(name);
        let Some(found) = found else {
            return Err(self.pdftex_fail(&format!("cannot find image file {name}")));
        };
        self.pdf.cur_file_name = Some(found.clone());
        let path = if std::path::Path::new(&found).is_absolute() {
            found.clone()
        } else {
            self.fs.cwd.join(&found).to_string_lossy().into_owned()
        };
        let data = self.fs.read(&found).map_or_else(|| Rc::from(&[][..]), |text| text.bytes());
        let named: Option<String> = named.map(|n| n.iter().filter_map(|&c| char::from_u32(c)).collect());
        let req = crate::image::PdfRequest {
            page,
            named: named.as_deref(),
            pagebox,
            version_wanted: (self.int_par(codes::PDF_MAJOR_VERSION_CODE), self.int_par(codes::PDF_MINOR_VERSION_CODE)),
            errorlevel: self.int_par(codes::PDF_INCLUSION_ERRORLEVEL_CODE),
        };
        let info = match crate::image::read(&data, &found, &path, &req) {
            Ok(i) => i,
            Err(crate::image::ImageError::Warn(m, i)) => {
                self.pdftex_warn(&m);
                *i
            }
            Err(crate::image::ImageError::Fail(m)) => return Err(self.pdftex_fail(&m)),
            Err(crate::image::ImageError::WarnThenFail(w, m)) => {
                self.pdftex_warn(&w);
                return Err(self.pdftex_fail(&m));
            }
        };
        if info.format == fastex_display::graphics::ImageFormat::Png
            && info.has_alpha
            && (self.pdf.fixed_major > 1 || self.pdf.fixed_minor >= 4)
            && self.pdf.transparent_page_group == 0
        {
            self.pdf.transparent_page_group = self.pdf.objs.new_objnum();
        }
        self.pdf.cur_file_name = None;
        Ok((info, attr))
    }

    fn find_image(&self, name: &str) -> Option<String> {
        if let Some(found) = self.fs.find_in_output_directory(name) {
            return Some(found);
        }
        if self.fs.read(name).is_some() {
            let p = std::path::Path::new(name);
            return Some(if p.is_absolute() || name.starts_with("./") || name.starts_with("../") {
                name.to_string()
            } else {
                format!("./{name}")
            });
        }
        let k = self.fs.kpse.as_ref()?;
        let p = k.find(name, fastex_kpse::Format::Tex)?;
        Some(p.to_string_lossy().into_owned())
    }

    /// `scale_image`: the image's size from its pixels, resolution and the given dimensions.
    pub(crate) fn scale_image(&mut self, k: i32) -> R<()> {
        let Some(x) = self.pdf.objs.ximage(k) else { return Ok(()) };
        let info = x.info.clone();
        let mut d = x.dims.clone();
        let rotated = info.rotate == 90 || info.rotate == 270;
        let (px, py, mut xr, mut yr) = if rotated {
            (info.height, info.width, info.y_res, info.x_res)
        } else {
            (info.width, info.height, info.x_res, info.y_res)
        };
        if xr > 65535 || yr > 65535 {
            xr = 0;
            yr = 0;
            self.pdf_warning("ext1", "too large image resolution ignored", true, true);
        }
        if px <= 0 || py <= 0 || xr < 0 || yr < 0 {
            return Err(self.pdf_error("ext1", "invalid image dimensions"));
        }
        if (xr != 0 || yr != 0) && ((px / 226) >= xr || (py / 226) >= yr) {
            xr = 0;
            yr = 0;
            self.pdf_warning("ext1", "too small image resolution ignored", true, true);
        }
        let (mut w, mut h) = (0, 0);
        if info.format == fastex_display::graphics::ImageFormat::Pdf {
            w = px;
            h = py;
        } else {
            let default_res = self.int_par(codes::PDF_IMAGE_RESOLUTION_CODE).clamp(0, 65535);
            if default_res > 0 && (xr == 0 || yr == 0) {
                xr = default_res;
                yr = default_res;
            }
            if d.width == NULL_FLAG && d.height == NULL_FLAG {
                if xr > 0 && yr > 0 {
                    w = ext_xn_over_d(ONE_HUNDRED_INCH, px, 100 * xr);
                    h = ext_xn_over_d(ONE_HUNDRED_INCH, py, 100 * yr);
                } else {
                    w = ext_xn_over_d(ONE_HUNDRED_INCH, px, 7200);
                    h = ext_xn_over_d(ONE_HUNDRED_INCH, py, 7200);
                }
            }
        }
        let (nw, nh, nd) = (d.width == NULL_FLAG, d.height == NULL_FLAG, d.depth == NULL_FLAG);
        if nw && nh && nd {
            d = Dims { width: w, height: h, depth: 0 };
        } else if nw {
            if nh {
                d.width = ext_xn_over_d(h, px, py);
                d.height = h - d.depth;
            } else if nd {
                d.width = ext_xn_over_d(d.height, px, py);
                d.depth = 0;
            } else {
                d.width = ext_xn_over_d(d.height + d.depth, px, py);
            }
        } else if nh && nd {
            d.height = ext_xn_over_d(d.width, py, px);
            d.depth = 0;
        } else if nh {
            d.height = ext_xn_over_d(d.width, py, px) - d.depth;
        } else if nd {
            d.depth = 0;
        }
        if let Some(x) = self.pdf.objs.ximage_mut(k) {
            x.dims = d;
        }
        Ok(())
    }

    /// The end of a PDF-mode job: "No pages of output." or the font files pdfTeX
    /// would embed. The `Output written on` line and the PDF statistics are not
    /// printed, as no PDF file is written.
    pub(crate) fn finish_pdf_file(&mut self) {
        if self.history == crate::engine::History::FatalErrorStop {
            if !self.pdf.aborted {
                self.print_err(" ==> Fatal error occurred, no output PDF file produced!");
            }
            return;
        }
        if self.pdf.total_pages == 0 {
            self.print_nl("No pages of output.");
            return;
        }
        if self.pdf.fixed_draftmode != 0 {
            self.pdf_warning("", "\\pdfdraftmode enabled, not changing output pdf", true, true);
            return;
        }
        self.report_missing_objects();
        self.report_font_files();
        self.report_missing_threads();
        self.pdf.log_ends_with_report = self.out.file_offset == 0;
    }

    /// Whether the log needs no closing newline: it ended a line where pdfTeX starts
    /// its `Output written on` report, which we omit and which would end the log.
    pub(crate) fn log_ends_with_pdf_report(&self) -> bool {
        self.pdf.log_ends_with_report
    }

    fn replace_included_font(&mut self, base: &str) {
        self.read_default_map();
        let b = base.as_bytes();
        let name =
            if b.len() > 7 && b[..6].iter().all(u8::is_ascii_uppercase) && b[6] == b'+' { &base[7..] } else { base };
        let (name, slant, extend) = split_slant_extend(name);
        let entries =
            self.pdf.caches.font_store.get_or_insert_with(fastex_font::FontStore::new).map_entries_for_ps_name(name);
        let thousandths = |v: f64, none: f64| if v == none { 0 } else { (v * 1000.0).round() as i64 };
        for e in entries {
            let Some(ff) = e.font_file.clone() else { continue };
            if thousandths(e.slant, 0.0) != slant
                || thousandths(e.extend, 1.0) != extend
                || !ff.to_ascii_lowercase().ends_with(".pfb") && !ff.to_ascii_lowercase().ends_with(".pfa")
            {
                continue;
            }
            if self.fs.kpse.as_ref().and_then(|k| k.find(&ff, fastex_kpse::Format::Type1)).is_none() {
                continue;
            }
            let key = (ff, e.slant.to_bits(), e.extend.to_bits(), e.font_file_full);
            match self.pdf.replaced_fonts.iter_mut().find(|f| f.0 == key.0 && f.1 == key.1 && f.2 == key.2) {
                Some(known) => known.3 |= key.3,
                None => self.pdf.replaced_fonts.push(key),
            }
            return;
        }
    }

    fn report_missing_objects(&mut self) {
        for k in self.pdf.objs.missing(ObjType::Page) {
            self.pdf_warning("dest", "Page ", true, false);
            self.print_int(self.pdf.objs.info_num(k));
            self.print_raw(" has been referenced but does not exist!");
            self.print_ln();
            self.print_ln();
        }
        for (typ, what, prepend, fixed) in
            [(ObjType::Dest, "dest", true, true), (ObjType::StructDest, "structure dest", false, false)]
        {
            for k in self.pdf.objs.missing(typ) {
                self.pdf_warning(what, "", prepend, false);
                self.print_obj_ident(k);
                self.print_raw(if fixed {
                    " has been referenced but does not exist, replaced by a fixed one"
                } else {
                    " has been referenced but does not exist"
                });
                self.print_ln();
                self.print_ln();
            }
        }
    }

    fn print_obj_ident(&mut self, k: i32) {
        match self.pdf.objs.info(k).cloned() {
            Some(ObjKey::Name(n)) => {
                self.print_raw("name{");
                for c in n {
                    self.print(c);
                }
                self.print_raw("}");
            }
            Some(ObjKey::Num(n)) => {
                self.print_raw("num");
                self.print_int(n);
            }
            None => {}
        }
    }

    fn report_missing_threads(&mut self) {
        for k in self.pdf.objs.missing(ObjType::Thread) {
            self.pdf_warning("thread", "destination ", true, false);
            self.print_obj_ident(k);
            self.print_raw(" has been referenced but does not exist, replaced by a fixed one");
            self.print_ln();
            self.print_ln();
        }
    }

    fn report_font_files(&mut self) {
        let mut files: Vec<(String, u64, u64, bool)> = self.pdf.replaced_fonts.clone();
        for k in self.pdf.objs.list(ObjType::Font) {
            let f = self.pdf.objs.info_num(k) as u32;
            let shares_file = |r: &FontRecord| r.used && r.num == -(f as i32);
            if !self.pdf.font(f).shows_chars && !self.pdf.fonts.iter().any(|r| shares_file(r) && r.shows_chars) {
                continue;
            }
            let Some(entry) = self.map_entry(f) else { continue };
            if let Some(enc) = entry.encoding_file.clone() {
                self.load_encoding(&enc);
            }
            if let Some(ff) = entry.font_file.clone() {
                let key = (ff, entry.slant.to_bits(), entry.extend.to_bits(), entry.font_file_full);
                if !files.iter().any(|f| f.0 == key.0 && f.1 == key.1 && f.2 == key.2) {
                    files.push(key);
                }
            }
        }
        files.sort_by(|a, b| {
            a.0.as_bytes()
                .cmp(b.0.as_bytes())
                .then(f64::from_bits(a.1).total_cmp(&f64::from_bits(b.1)))
                .then(f64::from_bits(a.2).total_cmp(&f64::from_bits(b.2)))
        });
        for (name, _, _, full) in files {
            let path = self.fs.kpse.as_ref().and_then(|k| k.find(&name, fastex_kpse::Format::Type1));
            let path = path.map_or(name.clone(), |p| p.to_string_lossy().into_owned());
            let (open, close) = if full { ("<<", ">>") } else { ("<", ">") };
            self.print_raw(open);
            self.print_raw(&path);
            self.print_raw(close);
        }
    }

    /// The end of the output file, PDF or DVI as `\pdfoutput` was fixed.
    pub fn finish_output(&mut self) {
        if self.pdf.fixed_pdfoutput.is_none() {
            let _ = self.fix_pdfoutput();
        }
        if self.pdf.fixed_pdfoutput.unwrap_or(0) > 0 {
            self.finish_pdf_file();
        } else {
            self.finish_dvi_file();
        }
    }

    /// `\pdfsavepos` in DVI mode, which reports positions offset by DVI's origin.
    pub(crate) fn dvi_save_pos(&mut self, cur_h: i32, cur_v: i32, page_height: i32) {
        self.pdf.last_x_pos = cur_h + 4736286;
        self.pdf.last_y_pos = page_height - cur_v - 4736286;
    }
}

/// Group indices from here on name form objects not yet imported into the page.
const PENDING_FORM: u32 = 1 << 30;
