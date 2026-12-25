//! pdfTeX's whatsit nodes: how `\pdfliteral`, `\pdfcolorstack`, `\pdfxform` and the
//! other PDF extensions are scanned, stored in lists, shown and measured.

use crate::codes;
use crate::engine::{Engine, R, Stop};
use crate::hash::Stream;
use crate::node::{NULL_FLAG, Node, Whatsit};
use crate::pdfobj::{Ident as ObjKey, ObjType, RawObj, Written};
use crate::segments::Uses;
use crate::state::Glue;
use crate::token::TokList;
use fastex_display::state::CATALOG;
use std::rc::Rc;

pub const SET_ORIGIN: u8 = 0;
pub const DIRECT_PAGE: u8 = 1;
pub const DIRECT_ALWAYS: u8 = 2;
pub const SCAN_SPECIAL: u8 = 3;

pub const COLORSTACK_SET: u8 = 0;
pub const COLORSTACK_PUSH: u8 = 1;
pub const COLORSTACK_POP: u8 = 2;
pub const COLORSTACK_CURRENT: u8 = 3;

pub const DEST_XYZ: u8 = 0;
pub const DEST_FIT: u8 = 1;
pub const DEST_FITH: u8 = 2;
pub const DEST_FITV: u8 = 3;
pub const DEST_FITB: u8 = 4;
pub const DEST_FITBH: u8 = 5;
pub const DEST_FITBV: u8 = 6;
pub const DEST_FITR: u8 = 7;

/// A destination or thread identifier: `num n` or `name{...}`.
#[derive(Clone, Debug)]
pub enum Ident {
    Num(i32),
    Name(TokList),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Page,
    Goto,
    Thread,
    User,
}

#[derive(Clone, Debug)]
pub enum StructId {
    Num(i32),
    Name(TokList),
    File(TokList),
}

/// An action of `\pdfstartlink`, `\pdfoutline` or `\pdfcatalog openaction`.
#[derive(Clone, Debug)]
pub struct Action {
    pub kind: ActionKind,
    pub user: Option<TokList>,
    pub file: Option<TokList>,
    pub id: Option<Ident>,
    pub page_toks: Option<TokList>,
    pub new_window: u8,
    pub struct_id: Option<StructId>,
}

#[derive(Clone, Debug)]
pub struct Dims {
    pub width: i32,
    pub height: i32,
    pub depth: i32,
}

#[derive(Clone, Debug)]
pub enum PdfNode {
    Literal { late: bool, mode: u8, toks: TokList },
    ColorStack { stack: i32, cmd: u8, toks: Option<TokList> },
    SetMatrix(TokList),
    Save,
    Restore,
    RefObj(i32),
    RefXForm { obj: i32, dims: Dims },
    RefXImage { obj: i32, dims: Dims },
    Annot { obj: i32, dims: Dims, toks: TokList },
    StartLink { obj: i32, dims: Dims, attr: Option<TokList>, action: Rc<Action> },
    EndLink,
    Dest { struct_obj: Option<i32>, id: Ident, kind: u8, zoom: Option<i32>, dims: Dims },
    Thread { start: bool, dims: Dims, attr: Option<TokList>, id: Ident },
    EndThread,
    SavePos,
    SnapRefPoint,
    SnapY { glue: Glue, final_skip: i32 },
    SnapYComp(i32),
    InterwordSpaceOn,
    InterwordSpaceOff,
    FakeSpace,
    RunningLinkOff,
    RunningLinkOn,
}

impl PdfNode {
    /// Width, height and depth of the nodes that take space: form and image references.
    pub fn size(&self) -> Option<(i32, i32, i32)> {
        match self {
            PdfNode::RefXForm { dims, .. } | PdfNode::RefXImage { dims, .. } => {
                Some((dims.width, dims.height, dims.depth))
            }
            _ => None,
        }
    }

    pub fn hash_into(&self, s: &mut Stream) {
        fn toks(s: &mut Stream, t: &TokList) {
            s.push(t.hash.0);
            s.push(t.hash.1);
        }
        fn opt(s: &mut Stream, t: &Option<TokList>) {
            match t {
                Some(t) => toks(s, t),
                None => s.push(u64::MAX),
            }
        }
        fn dims(s: &mut Stream, d: &Dims) {
            s.push(((d.width as u32 as u64) << 32) | d.height as u32 as u64);
            s.push(d.depth as u32 as u64);
        }
        fn ident(s: &mut Stream, i: &Ident) {
            match i {
                Ident::Num(n) => s.push(*n as u32 as u64),
                Ident::Name(t) => toks(s, t),
            }
        }
        match self {
            PdfNode::Literal { late, mode, toks: t } => {
                s.push(10 << 32 | (*late as u64) << 8 | *mode as u64);
                toks(s, t);
            }
            PdfNode::ColorStack { stack, cmd, toks: t } => {
                s.push(11 << 32 | (*cmd as u64) << 24 | *stack as u32 as u64);
                opt(s, t);
            }
            PdfNode::SetMatrix(t) => {
                s.push(12 << 32);
                toks(s, t);
            }
            PdfNode::Save => s.push(13 << 32),
            PdfNode::Restore => s.push(14 << 32),
            PdfNode::RefObj(o) => s.push(15 << 32 | *o as u32 as u64),
            PdfNode::RefXForm { obj, dims: d } => {
                s.push(16 << 32 | *obj as u32 as u64);
                dims(s, d);
            }
            PdfNode::RefXImage { obj, dims: d } => {
                s.push(17 << 32 | *obj as u32 as u64);
                dims(s, d);
            }
            PdfNode::Annot { obj, dims: d, toks: t } => {
                s.push(18 << 32 | *obj as u32 as u64);
                dims(s, d);
                toks(s, t);
            }
            PdfNode::StartLink { obj, dims: d, attr, action } => {
                s.push(19 << 32 | *obj as u32 as u64);
                dims(s, d);
                opt(s, attr);
                s.push(action.kind as u64);
                opt(s, &action.user);
                opt(s, &action.file);
                if let Some(i) = &action.id {
                    ident(s, i);
                }
                opt(s, &action.page_toks);
                s.push(action.new_window as u64);
            }
            PdfNode::EndLink => s.push(20 << 32),
            PdfNode::Dest { struct_obj, id, kind, zoom, dims: d } => {
                s.push(21 << 32 | (*kind as u64) << 8);
                s.push(struct_obj.unwrap_or(-1) as u32 as u64);
                s.push(zoom.unwrap_or(-1) as u32 as u64);
                ident(s, id);
                dims(s, d);
            }
            PdfNode::Thread { start, dims: d, attr, id } => {
                s.push(22 << 32 | *start as u64);
                dims(s, d);
                opt(s, attr);
                ident(s, id);
            }
            PdfNode::EndThread => s.push(23 << 32),
            PdfNode::SavePos => s.push(24 << 32),
            PdfNode::SnapRefPoint => s.push(25 << 32),
            PdfNode::SnapY { glue, final_skip } => {
                s.push(26 << 32 | *final_skip as u32 as u64);
                s.push(glue.hash64());
            }
            PdfNode::SnapYComp(r) => s.push(27 << 32 | *r as u32 as u64),
            PdfNode::InterwordSpaceOn => s.push(28 << 32),
            PdfNode::InterwordSpaceOff => s.push(29 << 32),
            PdfNode::FakeSpace => s.push(30 << 32),
            PdfNode::RunningLinkOff => s.push(31 << 32),
            PdfNode::RunningLinkOn => s.push(32 << 32),
        }
    }
}

/// The size of a whatsit node in a list, as pdfTeX's packaging and breaking see it.
pub fn whatsit_size(n: &Node) -> Option<(i32, i32, i32)> {
    match n {
        Node::Whatsit(w) => match &**w {
            Whatsit::Pdf(p) => p.size(),
            _ => None,
        },
        _ => None,
    }
}

impl Engine {
    pub fn pdf_error(&mut self, t: &str, p: &str) -> Stop {
        self.normalize_selector();
        self.print_err("pdfTeX error");
        if !t.is_empty() {
            self.print_raw(" (");
            self.print_raw(t);
            self.print_raw(")");
        }
        self.print_raw(": ");
        self.print_raw(p);
        self.succumb()
    }

    pub fn pdf_warning(&mut self, t: &str, p: &str, prepend_nl: bool, append_nl: bool) {
        if prepend_nl {
            self.print_ln();
        }
        self.print_raw("pdfTeX warning");
        if !t.is_empty() {
            self.print_raw(" (");
            self.print_raw(t);
            self.print_raw(")");
        }
        self.print_raw(": ");
        self.print_raw(p);
        if append_nl {
            self.print_ln();
        }
        self.warning_issued();
    }

    /// The warning format of pdfTeX's C code, `pdftex_warn`.
    pub fn pdftex_warn(&mut self, message: &str) {
        self.print_ln();
        self.print_ln();
        self.print_raw("pdfTeX warning: ");
        let name = self.fs.kpse.as_ref().map_or("pdftex", |k| k.progname()).to_string();
        self.print_raw(&name);
        if let Some(file) = self.pdf.cur_file_name.clone() {
            self.print_raw(" (file ");
            self.print_raw(&file);
            self.print_raw(")");
        }
        self.print_raw(": ");
        for c in message.chars() {
            self.print(c as u32);
        }
        self.print_ln();
    }

    /// The fatal error format of pdfTeX's C code, `pdftex_fail`.
    pub fn pdftex_fail(&mut self, message: &str) -> Stop {
        self.print_ln();
        self.print_raw("!pdfTeX error: ");
        let name = self.fs.kpse.as_ref().map_or("pdftex", |k| k.progname()).to_string();
        self.print_raw(&name);
        if let Some(file) = self.pdf.cur_file_name.clone() {
            self.print_raw(" (file ");
            self.print_raw(&file);
            self.print_raw(")");
        }
        self.print_raw(": ");
        self.print_raw(message);
        self.print_ln();
        self.print_raw(" ==> Fatal error occurred, no output PDF file produced!");
        self.print_ln();
        self.history = crate::engine::History::FatalErrorStop;
        self.pdf.aborted = true;
        Stop::Fatal
    }

    fn check_pdfoutput(&mut self, name: &str, is_error: bool) -> R<()> {
        if self.int_par(codes::PDF_OUTPUT_CODE) <= 0 {
            if is_error {
                return Err(self.pdf_error(name, "not allowed in DVI mode (\\pdfoutput <= 0)"));
            }
            self.pdf_warning(name, "not allowed in DVI mode (\\pdfoutput <= 0); ignoring it", true, true);
        }
        Ok(())
    }

    pub fn scan_pdf_toks(&mut self) -> R<TokList> {
        let (toks, _) = self.scan_toks(false, true)?;
        Ok(TokList::new(toks))
    }

    fn scan_pdf_late_toks(&mut self) -> R<TokList> {
        let (toks, _) = self.scan_toks(false, false)?;
        Ok(TokList::new(toks))
    }

    pub fn tokens_to_string(&mut self, t: &TokList) -> Vec<u32> {
        let ns = self.begin_new_string();
        self.token_show(&t.toks);
        self.end_new_string(ns)
    }

    fn push_pdf_node(&mut self, n: PdfNode) {
        self.cur_list.push(Node::Whatsit(Rc::new(Whatsit::Pdf(n))));
    }

    fn set_tail_pdf_node(&mut self, n: PdfNode) {
        if let Some(Node::Whatsit(t)) = self.cur_list.last_mut() {
            *t = Rc::new(Whatsit::Pdf(n));
        }
    }

    fn scan_alt_rule(&mut self) -> R<Dims> {
        let mut d = Dims { width: NULL_FLAG, height: NULL_FLAG, depth: NULL_FLAG };
        loop {
            if self.scan_keyword("width")? {
                self.scan_normal_dimen()?;
                d.width = self.cur_val;
            } else if self.scan_keyword("height")? {
                self.scan_normal_dimen()?;
                d.height = self.cur_val;
            } else if self.scan_keyword("depth")? {
                self.scan_normal_dimen()?;
                d.depth = self.cur_val;
            } else {
                return Ok(d);
            }
        }
    }

    pub fn scan_action(&mut self) -> R<Action> {
        let mut a = Action {
            kind: ActionKind::Goto,
            user: None,
            file: None,
            id: None,
            page_toks: None,
            new_window: 0,
            struct_id: None,
        };
        a.kind = if self.scan_keyword("user")? {
            ActionKind::User
        } else if self.scan_keyword("goto")? {
            ActionKind::Goto
        } else if self.scan_keyword("thread")? {
            ActionKind::Thread
        } else {
            return Err(self.pdf_error("ext1", "action type missing"));
        };
        if a.kind == ActionKind::User {
            a.user = Some(self.scan_pdf_toks()?);
            return Ok(a);
        }
        if self.scan_keyword("file")? {
            a.file = Some(self.scan_pdf_toks()?);
        }
        if self.scan_keyword("struct")? {
            if a.kind != ActionKind::Goto {
                return Err(self.pdf_error("ext1", "only GoTo action can be used with `struct'"));
            }
            a.struct_id = Some(if a.file.is_some() {
                StructId::File(self.scan_pdf_toks()?)
            } else if self.scan_keyword("name")? {
                StructId::Name(self.scan_pdf_toks()?)
            } else if self.scan_keyword("num")? {
                self.scan_int()?;
                if self.cur_val <= 0 {
                    return Err(self.pdf_error("ext1", "num identifier must be positive"));
                }
                StructId::Num(self.cur_val)
            } else {
                return Err(self.pdf_error("ext1", "identifier type missing"));
            });
        }
        if self.scan_keyword("page")? {
            if a.kind != ActionKind::Goto {
                return Err(self.pdf_error("ext1", "only GoTo action can be used with `page'"));
            }
            a.kind = ActionKind::Page;
            self.scan_int()?;
            if self.cur_val <= 0 {
                return Err(self.pdf_error("ext1", "page number must be positive"));
            }
            a.id = Some(Ident::Num(self.cur_val));
            a.page_toks = Some(self.scan_pdf_toks()?);
        } else if self.scan_keyword("name")? {
            a.id = Some(Ident::Name(self.scan_pdf_toks()?));
        } else if self.scan_keyword("num")? {
            if a.kind == ActionKind::Goto && a.file.is_some() {
                return Err(self.pdf_error("ext1", "`goto' option cannot be used with both `file' and `num'"));
            }
            self.scan_int()?;
            if self.cur_val <= 0 {
                return Err(self.pdf_error("ext1", "num identifier must be positive"));
            }
            a.id = Some(Ident::Num(self.cur_val));
        } else {
            return Err(self.pdf_error("ext1", "identifier type missing"));
        }
        if self.scan_keyword("newwindow")? {
            a.new_window = 1;
            self.scan_optional_space()?;
        } else if self.scan_keyword("nonewwindow")? {
            a.new_window = 2;
            self.scan_optional_space()?;
        }
        if a.new_window > 0 && (!matches!(a.kind, ActionKind::Goto | ActionKind::Page) || a.file.is_none()) {
            return Err(self.pdf_error("ext1", "`newwindow'/`nonewwindow' must be used with `goto' and `file' option"));
        }
        Ok(a)
    }

    fn scan_ident(&mut self) -> R<Ident> {
        if self.scan_keyword("num")? {
            self.scan_int()?;
            if self.cur_val <= 0 {
                return Err(self.pdf_error("ext1", "num identifier must be positive"));
            }
            if self.cur_val > crate::pdfobj::MAX_HALFWORD {
                return Err(self.pdf_error("ext1", "number too big"));
            }
            Ok(Ident::Num(self.cur_val))
        } else if self.scan_keyword("name")? {
            Ok(Ident::Name(self.scan_pdf_toks()?))
        } else {
            Err(self.pdf_error("ext1", "identifier type missing"))
        }
    }

    pub fn obj_key(&mut self, id: &Ident) -> ObjKey {
        match id {
            Ident::Num(n) => ObjKey::Num(*n),
            Ident::Name(t) => ObjKey::Name(self.tokens_to_string(t)),
        }
    }

    /// pdfTeX's extension commands other than `\openout`, `\write`, `\closeout`,
    /// `\special`, `\immediate` and `\setlanguage`.
    pub fn pdftex_extension(&mut self) -> R<()> {
        match self.cur_chr {
            codes::PDF_LITERAL_NODE => {
                self.check_pdfoutput("\\pdfliteral", true)?;
                let late = self.scan_keyword("shipout")?;
                self.push_pdf_node(PdfNode::Literal { late, mode: SET_ORIGIN, toks: TokList::empty() });
                let mode = if self.scan_keyword("direct")? {
                    DIRECT_ALWAYS
                } else if self.scan_keyword("page")? {
                    DIRECT_PAGE
                } else {
                    SET_ORIGIN
                };
                let toks = if late { self.scan_pdf_late_toks()? } else { self.scan_pdf_toks()? };
                self.set_tail_pdf_node(PdfNode::Literal { late, mode, toks });
            }
            codes::PDF_COLORSTACK_NODE => self.scan_colorstack()?,
            codes::PDF_SETMATRIX_NODE => {
                self.check_pdfoutput("\\pdfsetmatrix", true)?;
                self.push_pdf_node(PdfNode::SetMatrix(TokList::empty()));
                let t = self.scan_pdf_toks()?;
                self.set_tail_pdf_node(PdfNode::SetMatrix(t));
            }
            codes::PDF_SAVE_NODE => {
                self.check_pdfoutput("\\pdfsave", true)?;
                self.push_pdf_node(PdfNode::Save);
            }
            codes::PDF_RESTORE_NODE => {
                self.check_pdfoutput("\\pdfrestore", true)?;
                self.push_pdf_node(PdfNode::Restore);
            }
            codes::PDF_OBJ_CODE => self.scan_pdfobj()?,
            codes::PDF_REFOBJ_NODE => {
                self.check_pdfoutput("\\pdfrefobj", true)?;
                self.scan_int()?;
                let n = self.cur_val;
                self.pdf_check_obj(ObjType::Obj, n)?;
                self.push_pdf_node(PdfNode::RefObj(n));
            }
            codes::PDF_XFORM_CODE => self.scan_xform()?,
            codes::PDF_REFXFORM_NODE => {
                self.check_pdfoutput("\\pdfrefxform", true)?;
                self.scan_int()?;
                let n = self.cur_val;
                self.pdf_check_obj(ObjType::XForm, n)?;
                let dims = self.pdf.objs.xform_dims(n);
                self.note_material();
                self.push_pdf_node(PdfNode::RefXForm { obj: n, dims });
            }
            codes::PDF_XIMAGE_CODE => {
                self.check_pdfoutput("\\pdfximage", true)?;
                self.check_pdfversion()?;
                self.scan_image()?;
            }
            codes::PDF_REFXIMAGE_NODE => {
                self.check_pdfoutput("\\pdfrefximage", true)?;
                self.scan_int()?;
                let n = self.cur_val;
                self.pdf_check_obj(ObjType::XImage, n)?;
                let dims = self.pdf.objs.ximage_dims(n);
                self.note_material();
                self.push_pdf_node(PdfNode::RefXImage { obj: n, dims });
            }
            codes::PDF_ANNOT_NODE => {
                self.check_pdfoutput("\\pdfannot", true)?;
                if self.scan_keyword("reserveobjnum")? {
                    self.pdf.last_annot = self.pdf.objs.new_objnum();
                    self.scan_optional_space()?;
                } else {
                    let k = if self.scan_keyword("useobjnum")? {
                        self.scan_int()?;
                        let k = self.cur_val;
                        if k <= 0 || k > self.pdf.objs.obj_ptr || self.pdf.objs.annot_set(k) {
                            return Err(self.pdf_error("ext1", "invalid object number"));
                        }
                        k
                    } else {
                        self.pdf.objs.new_objnum()
                    };
                    self.push_pdf_node(PdfNode::Annot {
                        obj: k,
                        dims: Dims { width: 0, height: 0, depth: 0 },
                        toks: TokList::empty(),
                    });
                    let dims = self.scan_alt_rule()?;
                    let toks = self.scan_pdf_toks()?;
                    self.set_tail_pdf_node(PdfNode::Annot { obj: k, dims, toks });
                    self.pdf.last_annot = k;
                }
            }
            codes::PDF_START_LINK_NODE => {
                self.check_pdfoutput("\\pdfstartlink", true)?;
                if self.mode.unsigned_abs() == codes::VMODE {
                    return Err(self.pdf_error("ext1", "\\pdfstartlink cannot be used in vertical mode"));
                }
                let k = self.pdf.objs.new_objnum();
                self.push_pdf_node(PdfNode::EndLink);
                let dims = self.scan_alt_rule()?;
                let attr = if self.scan_keyword("attr")? { Some(self.scan_pdf_toks()?) } else { None };
                let action = Rc::new(self.scan_action()?);
                self.set_tail_pdf_node(PdfNode::StartLink { obj: k, dims, attr, action });
                self.pdf.last_link = k;
            }
            codes::PDF_END_LINK_NODE => {
                self.check_pdfoutput("\\pdfendlink", true)?;
                if self.mode.unsigned_abs() == codes::VMODE {
                    return Err(self.pdf_error("ext1", "\\pdfendlink cannot be used in vertical mode"));
                }
                self.push_pdf_node(PdfNode::EndLink);
            }
            codes::PDF_OUTLINE_CODE => self.scan_outline()?,
            codes::PDF_DEST_NODE => self.scan_dest()?,
            codes::PDF_THREAD_NODE | codes::PDF_START_THREAD_NODE => {
                let start = self.cur_chr == codes::PDF_START_THREAD_NODE;
                self.check_pdfoutput(if start { "\\pdfstartthread" } else { "\\pdfthread" }, true)?;
                self.push_pdf_node(PdfNode::EndThread);
                let dims = self.scan_alt_rule()?;
                let attr = if self.scan_keyword("attr")? { Some(self.scan_pdf_toks()?) } else { None };
                let id = self.scan_ident()?;
                self.set_tail_pdf_node(PdfNode::Thread { start, dims, attr, id });
            }
            codes::PDF_END_THREAD_NODE => {
                self.check_pdfoutput("\\pdfendthread", true)?;
                self.push_pdf_node(PdfNode::EndThread);
            }
            codes::PDF_SAVE_POS_NODE => self.push_pdf_node(PdfNode::SavePos),
            codes::PDF_SNAP_REF_POINT_NODE => {
                self.check_pdfoutput("\\pdfsnaprefpoint", true)?;
                self.push_pdf_node(PdfNode::SnapRefPoint);
            }
            codes::PDF_SNAPY_NODE => {
                self.check_pdfoutput("\\pdfsnapy", true)?;
                self.scan_glue(codes::GLUE_VAL)?;
                if self.cur_glue.width < 0 {
                    return Err(self.pdf_error("ext1", "negative snap glue"));
                }
                let glue = self.cur_glue;
                self.push_pdf_node(PdfNode::SnapY { glue, final_skip: 0 });
            }
            codes::PDF_SNAPY_COMP_NODE => {
                self.check_pdfoutput("\\pdfsnapycomp", true)?;
                self.push_pdf_node(PdfNode::SnapYComp(0));
                self.scan_int()?;
                let r = self.cur_val.clamp(0, 1000);
                self.set_tail_pdf_node(PdfNode::SnapYComp(r));
            }
            codes::PDF_INFO_CODE
            | codes::PDF_CATALOG_CODE
            | codes::PDF_NAMES_CODE
            | codes::PDF_TRAILER_CODE
            | codes::PDF_TRAILER_ID_CODE => self.scan_document_toks()?,
            codes::PDF_INCLUDE_CHARS_CODE => {
                self.check_pdfoutput("\\pdfincludechars", true)?;
                self.scan_font_ident()?;
                let f = self.cur_val as u32;
                if f == 0 {
                    return Err(self.pdf_error("font", "invalid font identifier"));
                }
                self.pdf_check_vf(f)?;
                self.pdf_use_font_object(f);
                let t = self.scan_pdf_toks()?;
                for c in self.tokens_to_string(&t) {
                    self.mark_char(f, c);
                }
            }
            codes::PDF_FONT_ATTR_CODE | codes::PDF_NOBUILTIN_TOUNICODE_CODE => {
                let attr = self.cur_chr == codes::PDF_FONT_ATTR_CODE;
                self.check_pdfoutput(if attr { "\\pdffontattr" } else { "\\pdfnobuiltintounicode" }, true)?;
                self.scan_font_ident()?;
                if self.cur_val == 0 {
                    return Err(self.pdf_error("font", "invalid font identifier"));
                }
                if attr {
                    self.scan_pdf_toks()?;
                }
            }
            codes::PDF_MAP_FILE_CODE | codes::PDF_MAP_LINE_CODE => {
                let file = self.cur_chr == codes::PDF_MAP_FILE_CODE;
                self.check_pdfoutput(if file { "\\pdfmapfile" } else { "\\pdfmapline" }, true)?;
                let t = self.scan_pdf_toks()?;
                let s: String = self.tokens_to_string(&t).iter().filter_map(|&c| char::from_u32(c)).collect();
                self.pdf_map_item(file, &s);
            }
            codes::PDF_INTERWORD_SPACE_ON_NODE => {
                self.simple_pdf_node("\\pdfinterwordspaceon", PdfNode::InterwordSpaceOn)?
            }
            codes::PDF_INTERWORD_SPACE_OFF_NODE => {
                self.simple_pdf_node("\\pdfinterwordspaceoff", PdfNode::InterwordSpaceOff)?
            }
            codes::PDF_FAKE_SPACE_NODE => self.simple_pdf_node("\\pdffakespace", PdfNode::FakeSpace)?,
            codes::PDF_RUNNING_LINK_OFF_NODE => self.simple_pdf_node("\\pdfrunninglinkoff", PdfNode::RunningLinkOff)?,
            codes::PDF_RUNNING_LINK_ON_NODE => self.simple_pdf_node("\\pdfrunninglinkon", PdfNode::RunningLinkOn)?,
            codes::PDF_SPACE_FONT_CODE => {
                self.check_pdfoutput("\\pdfspacefont", true)?;
                let t = self.scan_pdf_toks()?;
                self.pdf.space_font_name =
                    self.tokens_to_string(&t).iter().filter_map(|&c| char::from_u32(c)).collect();
            }
            _ => return Err(self.confusion("ext1")),
        }
        Ok(())
    }

    fn simple_pdf_node(&mut self, name: &str, n: PdfNode) -> R<()> {
        self.check_pdfoutput(name, true)?;
        self.push_pdf_node(n);
        Ok(())
    }

    /// `\immediate` before `\pdfobj`, `\pdfxform` or `\pdfximage`; false for others.
    pub fn immediate_pdftex(&mut self) -> R<bool> {
        match self.cur_chr {
            codes::PDF_OBJ_CODE => {
                self.pdftex_extension()?;
                let k = self.pdf.last_obj;
                if !self.pdf.objs.raw_has_data(k) {
                    return Err(self.pdf_error("ext1", "`\\pdfobj reserveobjnum' cannot be used with \\immediate"));
                }
                self.pdf_write_obj(k)?;
            }
            codes::PDF_XFORM_CODE => {
                self.pdftex_extension()?;
                let k = self.pdf.last_xform;
                self.pdf_ship_form(k)?;
            }
            codes::PDF_XIMAGE_CODE => {
                self.pdftex_extension()?;
                let k = self.pdf.last_ximage;
                self.pdf_write_image(k)?;
            }
            _ => return Ok(false),
        }
        self.segments.uses(Uses::OUTSIDE);
        Ok(true)
    }

    fn scan_colorstack(&mut self) -> R<()> {
        self.check_pdfoutput("\\pdfcolorstack", true)?;
        self.scan_int()?;
        if self.cur_val >= self.pdf.colorstacks.len() as i32 {
            self.print_err("Unknown color stack number ");
            self.print_int(self.cur_val);
            self.help(&[
                "Allocate and initialize a color stack with \\\\pdfcolorstackinit.",
                "I'll use default color stack 0 here.",
                "Proceed, with fingers crossed.",
            ]);
            self.error()?;
            self.cur_val = 0;
        }
        if self.cur_val < 0 {
            self.print_err("Invalid negative color stack number");
            self.help(&["I'll use default color stack 0 here.", "Proceed, with fingers crossed."]);
            self.error()?;
            self.cur_val = 0;
        }
        let stack = self.cur_val;
        let cmd = if self.scan_keyword("set")? {
            Some(COLORSTACK_SET)
        } else if self.scan_keyword("push")? {
            Some(COLORSTACK_PUSH)
        } else if self.scan_keyword("pop")? {
            Some(COLORSTACK_POP)
        } else if self.scan_keyword("current")? {
            Some(COLORSTACK_CURRENT)
        } else {
            None
        };
        let Some(cmd) = cmd else {
            self.print_err("Color stack action is missing");
            self.help(&[
                "The expected actions for \\pdfcolorstack:",
                "    set, push, pop, current",
                "I'll ignore the color stack command.",
            ]);
            return self.error();
        };
        self.push_pdf_node(PdfNode::ColorStack { stack, cmd, toks: None });
        if cmd <= COLORSTACK_PUSH {
            let t = self.scan_pdf_toks()?;
            self.set_tail_pdf_node(PdfNode::ColorStack { stack, cmd, toks: Some(t) });
        }
        Ok(())
    }

    fn scan_pdfobj(&mut self) -> R<()> {
        self.check_pdfoutput("\\pdfobj", true)?;
        if self.scan_keyword("reserveobjnum")? {
            self.scan_optional_space()?;
            let k = self.pdf.objs.create_counted(ObjType::Obj);
            self.pdf.last_obj = k;
            return Ok(());
        }
        let mut k = -1;
        if self.scan_keyword("useobjnum")? {
            self.scan_int()?;
            k = self.cur_val;
            if k <= 0 || k > self.pdf.objs.obj_ptr || self.pdf.objs.raw_has_data(k) {
                self.segments.uses(Uses::OUTSIDE);
                self.pdf_warning("\\pdfobj", "invalid object number being ignored", true, true);
                self.pdf.retval = -1;
                k = -1;
            }
        }
        if k < 0 {
            k = self.pdf.objs.create_counted(ObjType::Obj);
        }
        self.pdf.mem_ptr += crate::pdfobj::PDFMEM_OBJ_SIZE;
        let mut raw = crate::pdfobj::RawObj::default();
        if self.scan_keyword("stream")? {
            raw.is_stream = true;
            if self.scan_keyword("attr")? {
                raw.stream_attr = Some(self.scan_pdf_toks()?);
            }
        }
        raw.is_file = self.scan_keyword("file")?;
        raw.data = Some(self.scan_pdf_toks()?);
        self.pdf.objs.set_raw(k, raw);
        self.pdf.last_obj = k;
        Ok(())
    }

    fn pdf_check_obj(&mut self, t: ObjType, n: i32) -> R<()> {
        if !self.pdf.objs.in_list(t, n) {
            return Err(self.pdf_error("ext1", "cannot find referenced object"));
        }
        Ok(())
    }

    fn scan_xform(&mut self) -> R<()> {
        self.check_pdfoutput("\\pdfxform", true)?;
        let k = self.pdf.objs.create_counted(ObjType::XForm);
        self.pdf.mem_ptr += crate::pdfobj::PDFMEM_XFORM_SIZE;
        let attr = if self.scan_keyword("attr")? { Some(self.scan_pdf_toks()?) } else { None };
        let resources = if self.scan_keyword("resources")? { Some(self.scan_pdf_toks()?) } else { None };
        self.scan_register_num()?;
        let n = self.cur_val;
        let Some(b) = self.st.eqtb.box_register(n).clone() else {
            return Err(self.pdf_error("ext1", "\\pdfxform cannot be used with a void box"));
        };
        self.change_box(n, None);
        self.pdf.objs.set_xform(k, crate::pdfobj::XForm { attr, resources, content: b, display: None });
        self.pdf.last_xform = k;
        Ok(())
    }

    fn scan_image(&mut self) -> R<()> {
        let k = self.pdf.objs.create_counted(ObjType::XImage);
        self.pdf.mem_ptr += crate::pdfobj::PDFMEM_XIMAGE_SIZE;
        let dims = self.scan_alt_rule()?;
        let attr = if self.scan_keyword("attr")? { Some(self.scan_pdf_toks()?) } else { None };
        let mut named = None;
        let mut page = 1;
        if self.scan_keyword("named")? {
            let t = self.scan_pdf_toks()?;
            named = Some(self.tokens_to_string(&t));
        } else if self.scan_keyword("page")? {
            self.scan_int()?;
            page = self.cur_val;
        }
        let colorspace = if self.scan_keyword("colorspace")? {
            self.scan_int()?;
            self.cur_val
        } else {
            0
        };
        let mut pagebox = self.scan_pdf_box_spec()?;
        if pagebox == 0 {
            pagebox = self.int_par(codes::PDF_PAGEBOX_CODE);
        }
        let t = self.scan_pdf_toks()?;
        let name: String = self.tokens_to_string(&t).iter().filter_map(|&c| char::from_u32(c)).collect();
        if self.int_par(codes::PDF_OPTION_ALWAYS_USE_PDFPAGEBOX_CODE) != 0 {
            self.pdf_warning(
                "PDF inclusion",
                "Primitive \\pdfoptionalwaysusepdfpagebox is obsolete; use \\pdfpagebox instead.",
                true,
                true,
            );
            let v = self.int_par(codes::PDF_OPTION_ALWAYS_USE_PDFPAGEBOX_CODE);
            self.set_int_par_global(codes::PDF_FORCE_PAGEBOX_CODE, v);
            self.set_int_par_global(codes::PDF_OPTION_ALWAYS_USE_PDFPAGEBOX_CODE, 0);
            self.pdf.warn_pdfpagebox = false;
        }
        if self.int_par(codes::PDF_OPTION_PDF_INCLUSION_ERRORLEVEL_CODE) != 0 {
            self.pdf_warning(
                "PDF inclusion",
                "Primitive \\pdfoptionpdfinclusionerrorlevel is obsolete; use \\pdfinclusionerrorlevel instead.",
                true,
                true,
            );
            let v = self.int_par(codes::PDF_OPTION_PDF_INCLUSION_ERRORLEVEL_CODE);
            self.set_int_par_global(codes::PDF_INCLUSION_ERRORLEVEL_CODE, v);
            self.set_int_par_global(codes::PDF_OPTION_PDF_INCLUSION_ERRORLEVEL_CODE, 0);
        }
        if self.int_par(codes::PDF_FORCE_PAGEBOX_CODE) > 0 {
            if self.pdf.warn_pdfpagebox {
                self.pdf_warning(
                    "PDF inclusion",
                    "Primitive \\pdfforcepagebox is obsolete; use \\pdfpagebox instead.",
                    true,
                    true,
                );
                self.pdf.warn_pdfpagebox = false;
            }
            pagebox = self.int_par(codes::PDF_FORCE_PAGEBOX_CODE);
        }
        if pagebox == 0 {
            pagebox = crate::image::BOX_CROP;
        }
        let image = self.read_image(&name, page, named, colorspace, pagebox, attr)?;
        self.pdf.objs.set_ximage(k, image, dims);
        self.scale_image(k)?;
        self.pdf.last_ximage = k;
        self.pdf.last_ximage_pages = self.pdf.objs.ximage(k).map_or(0, |i| i.info.pages);
        self.pdf.last_ximage_colordepth = self.pdf.objs.ximage(k).map_or(0, |i| i.info.color_depth);
        Ok(())
    }

    fn set_int_par_global(&mut self, code: u32, v: i32) {
        let level = self.st.eqtb.int_level(code);
        self.st.write(crate::state::Loc::IntPar(code as u16), v, level);
    }

    fn scan_pdf_box_spec(&mut self) -> R<i32> {
        Ok(if self.scan_keyword("mediabox")? {
            1
        } else if self.scan_keyword("cropbox")? {
            2
        } else if self.scan_keyword("bleedbox")? {
            3
        } else if self.scan_keyword("trimbox")? {
            4
        } else if self.scan_keyword("artbox")? {
            5
        } else {
            0
        })
    }

    fn scan_outline(&mut self) -> R<()> {
        self.check_pdfoutput("\\pdfoutline", true)?;
        let attr = if self.scan_keyword("attr")? { Some(self.scan_pdf_toks()?) } else { None };
        let action = self.scan_action()?;
        let count = if self.scan_keyword("count")? {
            self.scan_int()?;
            self.cur_val
        } else {
            0
        };
        let title = self.scan_pdf_toks()?;
        if self.prov.enabled {
            let of_document = action.kind == ActionKind::Goto && action.file.is_none();
            let id = action.id.as_ref().filter(|_| of_document);
            let target = id.map(|id| self.obj_key(id));
            self.note_outline(count, &title.toks, target);
        }
        self.check_pdfversion()?;
        let j = self.pdf.objs.create(ObjType::Others, ObjKey::Num(0));
        self.pdf.objs.begin_obj(j, 1);
        self.write_action(&action);
        self.pdf.objs.end_obj();
        let k = self.pdf.objs.create(ObjType::Outline, ObjKey::Num(0));
        self.pdf.mem_ptr += crate::pdfobj::PDFMEM_OUTLINE_SIZE;
        let t = self.pdf.objs.create(ObjType::Others, ObjKey::Num(0));
        self.pdf.objs.begin_obj(t, 1);
        self.pdf.objs.end_obj();
        self.pdf.add_outline(k, count, attr.is_some(), title);
        Ok(())
    }

    fn scan_dest(&mut self) -> R<()> {
        self.check_pdfoutput("\\pdfdest", true)?;
        self.push_pdf_node(PdfNode::EndThread);
        let mut struct_obj = None;
        let typ = if self.scan_keyword("struct")? {
            self.scan_int()?;
            if self.cur_val <= 0 {
                return Err(self.pdf_error("ext1", "struct identifier must be positive"));
            }
            struct_obj = Some(self.cur_val);
            ObjType::StructDest
        } else {
            ObjType::Dest
        };
        let id = if self.scan_keyword("num")? {
            self.scan_int()?;
            if self.cur_val <= 0 {
                return Err(self.pdf_error("ext1", "num identifier must be positive"));
            }
            if self.cur_val > crate::pdfobj::MAX_HALFWORD {
                return Err(self.pdf_error("ext1", "number too big"));
            }
            Ident::Num(self.cur_val)
        } else if self.scan_keyword("name")? {
            Ident::Name(self.scan_pdf_toks()?)
        } else {
            return Err(self.pdf_error("ext1", "identifier type missing"));
        };
        let mut zoom = None;
        let kind = if self.scan_keyword("xyz")? {
            if self.scan_keyword("zoom")? {
                self.scan_int()?;
                if self.cur_val > crate::pdfobj::MAX_HALFWORD {
                    return Err(self.pdf_error("ext1", "number too big"));
                }
                zoom = Some(self.cur_val);
            }
            DEST_XYZ
        } else if self.scan_keyword("fitbh")? {
            DEST_FITBH
        } else if self.scan_keyword("fitbv")? {
            DEST_FITBV
        } else if self.scan_keyword("fitb")? {
            DEST_FITB
        } else if self.scan_keyword("fith")? {
            DEST_FITH
        } else if self.scan_keyword("fitv")? {
            DEST_FITV
        } else if self.scan_keyword("fitr")? {
            DEST_FITR
        } else if self.scan_keyword("fit")? {
            DEST_FIT
        } else {
            return Err(self.pdf_error("ext1", "destination type missing"));
        };
        self.scan_optional_space()?;
        let dims = if kind == DEST_FITR { self.scan_alt_rule()? } else { Dims { width: 0, height: 0, depth: 0 } };
        let key = self.obj_key(&id);
        if self.pdf.objs.is_made(typ, &key) {
            self.segments.uses(Uses::OUTSIDE);
            self.warn_dest_dup(&id, "ext4", "has been already used, duplicate ignored");
            self.cur_list.pop();
        } else {
            if typ == ObjType::Dest {
                self.note_destination(&key);
            }
            self.set_tail_pdf_node(PdfNode::Dest { struct_obj, id, kind, zoom, dims });
        }
        Ok(())
    }

    pub fn warn_dest_dup(&mut self, id: &Ident, s1: &str, s2: &str) {
        if self.int_par(codes::PDF_SUPPRESS_WARNING_DUP_DEST_CODE) > 0 {
            return;
        }
        self.pdf_warning(s1, "destination with the same identifier (", true, false);
        match id {
            Ident::Name(t) => {
                self.print_raw("name");
                self.print_mark(t);
            }
            Ident::Num(n) => {
                self.print_raw("num");
                self.print_int(*n);
            }
        }
        self.print_raw(") ");
        self.print_raw(s2);
        self.print_ln();
        self.show_context();
    }

    fn scan_document_toks(&mut self) -> R<()> {
        let c = self.cur_chr;
        let (name, is_error) = match c {
            codes::PDF_INFO_CODE => ("\\pdfinfo", false),
            codes::PDF_CATALOG_CODE => ("\\pdfcatalog", false),
            codes::PDF_NAMES_CODE => ("\\pdfnames", true),
            codes::PDF_TRAILER_CODE => ("\\pdftrailer", false),
            _ => ("\\pdftrailerid", false),
        };
        self.check_pdfoutput(name, is_error)?;
        let t = self.scan_pdf_toks()?;
        if c == codes::PDF_CATALOG_CODE
            && let Some(d) = self.display.as_deref_mut()
        {
            let entries = RawObj { data: Some(t.clone()), is_stream: false, stream_attr: None, is_file: false };
            d.pdf_objects.push((CATALOG, Written::Raw(Rc::new(entries))));
        }
        if self.int_par(codes::PDF_OUTPUT_CODE) > 0 || c == codes::PDF_NAMES_CODE {
            self.pdf.document_toks.push((c, t));
        }
        if c == codes::PDF_CATALOG_CODE && self.scan_keyword("openaction")? {
            if self.pdf.catalog_openaction != 0 {
                return Err(self.pdf_error("ext1", "duplicate of openaction"));
            }
            let action = self.scan_action()?;
            self.check_pdfversion()?;
            let k = self.pdf.objs.create(ObjType::Others, ObjKey::Num(0));
            self.pdf.objs.begin_obj(k, 1);
            if self.int_par(codes::PDF_OUTPUT_CODE) > 0 {
                self.pdf.catalog_openaction = k;
            }
            self.write_action(&action);
            self.pdf.objs.end_obj();
        }
        Ok(())
    }

    /// The object lookups that writing an action does: page, destination, thread and
    /// structure destination objects come into existence when first referenced.
    pub fn write_action(&mut self, a: &Action) {
        if a.kind == ActionKind::User {
            return;
        }
        match a.kind {
            ActionKind::Page if a.file.is_none() => {
                if let Some(Ident::Num(n)) = a.id {
                    self.pdf.objs.refer_to(ObjType::Page, ObjKey::Num(n));
                }
            }
            ActionKind::Goto | ActionKind::Thread if a.file.is_none() => {
                let t = if a.kind == ActionKind::Goto { ObjType::Dest } else { ObjType::Thread };
                if let Some(id) = &a.id {
                    let key = self.obj_key(id);
                    self.pdf.objs.refer_to(t, key);
                }
            }
            _ => {}
        }
        if a.file.is_none() {
            match &a.struct_id {
                Some(StructId::Num(n)) => {
                    self.pdf.objs.refer_to(ObjType::StructDest, ObjKey::Num(*n));
                }
                Some(StructId::Name(t)) => {
                    let key = ObjKey::Name(self.tokens_to_string(t));
                    self.pdf.objs.refer_to(ObjType::StructDest, key);
                }
                _ => {}
            }
        }
    }

    fn print_dims(&mut self, d: &Dims) {
        self.print_raw("(");
        self.print_rule_dimen(d.height);
        self.print_char(b'+' as u32);
        self.print_rule_dimen(d.depth);
        self.print_raw(")x");
        self.print_rule_dimen(d.width);
    }

    fn print_mark_or_clobbered(&mut self, t: Option<&TokList>) {
        match t {
            Some(t) => self.print_mark(t),
            None => {
                self.print_char(b'{' as u32);
                self.print_esc("CLOBBERED.");
                self.print_char(b'}' as u32);
            }
        }
    }

    pub fn display_pdf_whatsit(&mut self, p: &PdfNode) {
        match p {
            PdfNode::Literal { late, mode, toks } => {
                self.print_esc("pdfliteral");
                if *late {
                    self.print_raw(" shipout");
                }
                match *mode {
                    DIRECT_PAGE => self.print_raw(" page"),
                    DIRECT_ALWAYS => self.print_raw(" direct"),
                    _ => {}
                }
                self.print_mark(toks);
            }
            PdfNode::ColorStack { stack, cmd, toks } => {
                self.print_esc("pdfcolorstack ");
                self.print_int(*stack);
                self.print_raw(match *cmd {
                    COLORSTACK_SET => " set ",
                    COLORSTACK_PUSH => " push ",
                    COLORSTACK_POP => " pop",
                    _ => " current",
                });
                if let Some(t) = toks {
                    self.print_mark(t);
                }
            }
            PdfNode::SetMatrix(t) => {
                self.print_esc("pdfsetmatrix");
                self.print_mark(t);
            }
            PdfNode::Save => self.print_esc("pdfsave"),
            PdfNode::Restore => self.print_esc("pdfrestore"),
            PdfNode::RefObj(n) => {
                self.print_esc("pdfrefobj");
                let raw = self.pdf.objs.raw(*n).cloned().unwrap_or_default();
                if raw.is_stream {
                    if let Some(a) = &raw.stream_attr {
                        self.print_raw(" attr");
                        self.print_mark(a);
                    }
                    self.print_raw(" stream");
                }
                if raw.is_file {
                    self.print_raw(" file");
                }
                self.print_mark_or_clobbered(raw.data.as_ref());
            }
            PdfNode::RefXForm { obj, .. } | PdfNode::RefXImage { obj, .. } => {
                let form = matches!(p, PdfNode::RefXForm { .. });
                self.print_esc(if form { "pdfrefxform" } else { "pdfrefximage" });
                let d = if form { self.pdf.objs.xform_dims(*obj) } else { self.pdf.objs.ximage_dims(*obj) };
                self.print_raw("(");
                self.print_scaled(d.height);
                self.print_char(b'+' as u32);
                self.print_scaled(d.depth);
                self.print_raw(")x");
                self.print_scaled(d.width);
            }
            PdfNode::Annot { dims, toks, .. } => {
                self.print_esc("pdfannot");
                self.print_dims(dims);
                self.print_mark(toks);
            }
            PdfNode::StartLink { dims, attr, action, .. } => {
                self.print_esc("pdfstartlink");
                self.print_dims(dims);
                if let Some(a) = attr {
                    self.print_raw(" attr");
                    self.print_mark(a);
                }
                self.print_raw(" action");
                if action.kind == ActionKind::User {
                    self.print_raw(" user");
                    if let Some(u) = &action.user {
                        self.print_mark(u);
                    }
                    return;
                }
                if let Some(f) = &action.file {
                    self.print_raw(" file");
                    self.print_mark(f);
                }
                match (&action.kind, &action.id) {
                    (ActionKind::Goto, Some(Ident::Name(t))) => {
                        self.print_raw(" goto name");
                        self.print_mark(t);
                    }
                    (ActionKind::Goto, Some(Ident::Num(n))) => {
                        self.print_raw(" goto num");
                        self.print_int(*n);
                    }
                    (ActionKind::Page, Some(Ident::Num(n))) => {
                        self.print_raw(" page");
                        self.print_int(*n);
                        if let Some(t) = &action.page_toks {
                            self.print_mark(t);
                        }
                    }
                    (ActionKind::Thread, Some(Ident::Name(t))) => {
                        self.print_raw(" thread name");
                        self.print_mark(t);
                    }
                    (ActionKind::Thread, Some(Ident::Num(n))) => {
                        self.print_raw(" thread num");
                        self.print_int(*n);
                    }
                    _ => {}
                }
            }
            PdfNode::EndLink => self.print_esc("pdfendlink"),
            PdfNode::Dest { struct_obj, id, kind, zoom, dims } => {
                self.print_esc("pdfdest");
                if let Some(s) = struct_obj {
                    self.print_raw(" struct");
                    self.print_int(*s);
                }
                match id {
                    Ident::Name(t) => {
                        self.print_raw(" name");
                        self.print_mark(t);
                    }
                    Ident::Num(n) => {
                        self.print_raw(" num");
                        self.print_int(*n);
                    }
                }
                self.print_raw(" ");
                match *kind {
                    DEST_XYZ => {
                        self.print_raw("xyz");
                        if let Some(z) = zoom {
                            self.print_raw(" zoom");
                            self.print_int(*z);
                        }
                    }
                    DEST_FITBH => self.print_raw("fitbh"),
                    DEST_FITBV => self.print_raw("fitbv"),
                    DEST_FITB => self.print_raw("fitb"),
                    DEST_FITH => self.print_raw("fith"),
                    DEST_FITV => self.print_raw("fitv"),
                    DEST_FITR => {
                        self.print_raw("fitr");
                        self.print_dims(dims);
                    }
                    DEST_FIT => self.print_raw("fit"),
                    _ => self.print_raw("unknown!"),
                }
            }
            PdfNode::Thread { start, dims, attr, id } => {
                self.print_esc(if *start { "pdfstartthread" } else { "pdfthread" });
                self.print_dims(dims);
                if let Some(a) = attr {
                    self.print_raw(" attr");
                    self.print_mark(a);
                }
                match id {
                    Ident::Name(t) => {
                        self.print_raw(" name");
                        self.print_mark(t);
                    }
                    Ident::Num(n) => {
                        self.print_raw(" num");
                        self.print_int(*n);
                    }
                }
            }
            PdfNode::EndThread => self.print_esc("pdfendthread"),
            PdfNode::SavePos => self.print_esc("pdfsavepos"),
            PdfNode::SnapRefPoint => self.print_esc("pdfsnaprefpoint"),
            PdfNode::SnapY { glue, final_skip } => {
                self.print_esc("pdfsnapy");
                self.print_char(b' ' as u32);
                self.print_spec(glue, "");
                self.print_char(b' ' as u32);
                self.print_scaled(*final_skip);
            }
            PdfNode::SnapYComp(r) => {
                self.print_esc("pdfsnapycomp");
                self.print_char(b' ' as u32);
                self.print_int(*r);
            }
            PdfNode::InterwordSpaceOn => self.print_esc("pdfinterwordspaceon"),
            PdfNode::InterwordSpaceOff => self.print_esc("pdfinterwordspaceoff"),
            PdfNode::FakeSpace => self.print_esc("pdffakespace"),
            PdfNode::RunningLinkOff => self.print_esc("pdfrunninglinkoff"),
            PdfNode::RunningLinkOn => self.print_esc("pdfrunninglinkon"),
        }
    }

    /// The `last_item` values pdfTeX's extensions report.
    pub fn pdf_last_item(&self, m: u32) -> Option<i32> {
        Some(match m {
            codes::PDF_LAST_OBJ_CODE => self.pdf.last_obj,
            codes::PDF_LAST_XFORM_CODE => self.pdf.last_xform,
            codes::PDF_LAST_XIMAGE_CODE => self.pdf.last_ximage,
            codes::PDF_LAST_XIMAGE_PAGES_CODE => self.pdf.last_ximage_pages,
            codes::PDF_LAST_ANNOT_CODE => self.pdf.last_annot,
            codes::PDF_LAST_X_POS_CODE => self.pdf.last_x_pos,
            codes::PDF_LAST_Y_POS_CODE => self.pdf.last_y_pos,
            codes::PDF_RETVAL_CODE => self.pdf.retval,
            codes::PDF_LAST_XIMAGE_COLORDEPTH_CODE => self.pdf.last_ximage_colordepth,
            codes::PDF_LAST_LINK_CODE => self.pdf.last_link,
            _ => return None,
        })
    }

    /// Scans the arguments of pdfTeX's expandable PDF commands. Returns the text to
    /// print, or `None` for commands this does not handle.
    pub fn pdf_convert(&mut self, c: u32) -> R<Option<Vec<u32>>> {
        let text: String = match c {
            codes::PDF_FONT_NAME_CODE | codes::PDF_FONT_OBJNUM_CODE => {
                self.scan_font_ident()?;
                let f = self.cur_val as u32;
                if f == 0 {
                    return Err(self.pdf_error("font", "invalid font identifier"));
                }
                self.pdf_check_vf(f)?;
                self.pdf_use_font_object(f);
                let owner = self.pdf.font_owner(f);
                if c == codes::PDF_FONT_NAME_CODE {
                    self.font_number_in_pdftex(owner).to_string()
                } else {
                    self.pdf.font_num.get(owner as usize).copied().unwrap_or(0).to_string()
                }
            }
            codes::PDF_PAGE_REF_CODE => {
                self.scan_int()?;
                if self.cur_val <= 0 {
                    return Err(self.pdf_error("pageref", "invalid page number"));
                }
                self.pdf.objs.get(ObjType::Page, ObjKey::Num(self.cur_val)).to_string()
            }
            codes::PDF_XFORM_NAME_CODE => {
                self.scan_int()?;
                let n = self.cur_val;
                self.pdf_check_obj(ObjType::XForm, n)?;
                self.pdf.objs.info_num(n).to_string()
            }
            codes::PDF_COLORSTACK_INIT_CODE => {
                let page = self.scan_keyword("page")?;
                let mode = if self.scan_keyword("direct")? {
                    DIRECT_ALWAYS
                } else if self.scan_keyword("page")? {
                    DIRECT_PAGE
                } else {
                    SET_ORIGIN
                };
                let s = self.scanner_status;
                let w = self.warning_index;
                let saved = std::mem::take(&mut self.def_buf);
                let t = self.scan_pdf_toks()?;
                self.def_buf = saved;
                self.warning_index = w;
                self.scanner_status = s;
                let init: String = self.tokens_to_string(&t).iter().filter_map(|&c| char::from_u32(c)).collect();
                let mut v = self.pdf.new_colorstack(init, mode, page);
                if v < 0 {
                    self.print_err("Too many color stacks");
                    self.help(&[
                        "The number of color stacks is limited to 32768.",
                        "I'll use the default color stack 0 here.",
                    ]);
                    self.error()?;
                    v = 0;
                }
                v.to_string()
            }
            codes::PDF_XIMAGE_BBOX_CODE => {
                self.scan_int()?;
                let n = self.cur_val;
                self.pdf_check_obj(ObjType::XImage, n)?;
                self.scan_int()?;
                let j = self.cur_val;
                if !(1..=4).contains(&j) {
                    return Err(self.pdf_error("pdfximagebbox", "invalid parameter"));
                }
                let info = self.pdf.objs.ximage(n).map(|i| i.info.clone());
                let v = match info {
                    Some(i) if i.format == fastex_display::graphics::ImageFormat::Pdf => match j {
                        1 => i.orig_x,
                        2 => i.orig_y,
                        3 => i.orig_x + i.width,
                        _ => i.orig_y + i.height,
                    },
                    _ => 0,
                };
                let ns = self.begin_new_string();
                self.print_scaled(v);
                self.print_raw("pt");
                return Ok(Some(self.end_new_string(ns)));
            }
            _ => return Ok(None),
        };
        Ok(Some(text.chars().map(|c| c as u32).collect()))
    }
}

impl std::fmt::Debug for TokList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TokList({} tokens)", self.toks.len())
    }
}
