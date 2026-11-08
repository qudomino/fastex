//! pdfTeX's cross-reference table, kept without writing a file: object numbers are
//! handed out exactly as pdfTeX hands them out, so `\pdflastobj` and its relatives
//! report the same numbers.

use crate::node::BoxNode;
use crate::pdfwhatsit::Dims;
use crate::token::TokList;
use rustc_hash::FxHashMap;
use std::rc::Rc;

pub const MAX_HALFWORD: i32 = 0xFFF_FFFF;
pub const OBJ_TAB_SIZE: i32 = 1000;
pub const PDFMEM_OBJ_SIZE: i32 = 4;
pub const PDFMEM_XFORM_SIZE: i32 = 6;
pub const PDFMEM_XIMAGE_SIZE: i32 = 5;
pub const PDFMEM_OUTLINE_SIZE: i32 = 8;
pub const PDFMEM_BEAD_SIZE: i32 = 5;
const PDF_OS_MAX_OBJS: i32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjType {
    Others = 0,
    Page = 1,
    Pages = 2,
    Font = 3,
    Outline = 4,
    Dest = 5,
    StructDest = 6,
    Obj = 7,
    XForm = 8,
    XImage = 9,
    Thread = 10,
}

/// What identifies an object within its type: a number, or a name for named
/// destinations and threads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ident {
    Num(i32),
    Name(Vec<u32>),
}

#[derive(Clone, Debug, Default)]
pub struct RawObj {
    pub data: Option<TokList>,
    pub is_stream: bool,
    pub stream_attr: Option<TokList>,
    pub is_file: bool,
}

#[derive(Clone)]
pub struct XForm {
    pub attr: Option<TokList>,
    pub resources: Option<TokList>,
    pub content: Rc<BoxNode>,
    pub display: Option<Rc<fastex_display::Page>>,
}

#[derive(Clone)]
pub struct XImage {
    pub info: crate::image::ImageInfo,
    pub dims: Dims,
    pub attr: Option<TokList>,
}

#[derive(Clone, Default)]
enum Aux {
    #[default]
    None,
    Raw(RawObj),
    XForm(Box<XForm>),
    XImage(Box<XImage>),
    Set,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Status {
    Fresh,
    Scheduled,
    Written,
}

#[derive(Clone)]
struct Entry {
    typ: ObjType,
    info: Ident,
    status: Status,
    aux: Aux,
}

/// The objects pdfTeX would have created so far. The tables are shared between
/// clones until one of them changes, so checkpoints copy them lazily.
#[derive(Clone)]
pub struct PdfObjects {
    entries: Rc<Vec<Entry>>,
    lists: Rc<FxHashMap<ObjType, Vec<i32>>>,
    index: Rc<FxHashMap<(ObjType, Ident), i32>>,
    pub obj_ptr: i32,
    pub sys_obj_ptr: i32,
    counts: FxHashMap<ObjType, i32>,
    pub dest_names: i32,
    pub os_enable: bool,
    pub objcompresslevel: i32,
    os_cur: i32,
    os_idx: i32,
    pub os_count: i32,
    in_os: bool,
}

impl Default for PdfObjects {
    fn default() -> Self {
        PdfObjects {
            entries: Rc::default(),
            lists: Rc::default(),
            index: Rc::default(),
            obj_ptr: 0,
            sys_obj_ptr: 0,
            counts: FxHashMap::default(),
            dest_names: 0,
            os_enable: false,
            objcompresslevel: 0,
            os_cur: 0,
            os_idx: 0,
            os_count: 0,
            in_os: false,
        }
    }
}

impl PdfObjects {
    fn entry(&self, n: i32) -> Option<&Entry> {
        if n <= 0 {
            return None;
        }
        self.entries.get(n as usize - 1)
    }

    fn entry_mut(&mut self, n: i32) -> Option<&mut Entry> {
        if n <= 0 {
            return None;
        }
        Rc::make_mut(&mut self.entries).get_mut(n as usize - 1)
    }

    /// `pdf_create_obj`: a new object of type `t` identified by `info`.
    pub fn create(&mut self, t: ObjType, info: Ident) -> i32 {
        self.sys_obj_ptr += 1;
        self.obj_ptr = self.sys_obj_ptr;
        let n = self.obj_ptr;
        Rc::make_mut(&mut self.entries).push(Entry {
            typ: t,
            info: info.clone(),
            status: Status::Fresh,
            aux: Aux::None,
        });
        Rc::make_mut(&mut self.index).insert((t, info.clone()), n);
        if t == ObjType::Page {
            let key = |e: &Entry| match e.info {
                Ident::Num(i) => i,
                Ident::Name(_) => 0,
            };
            let i = key(&self.entries[n as usize - 1]);
            let entries = &self.entries;
            let list = Rc::make_mut(&mut self.lists).entry(t).or_default();
            let at = list.iter().position(|&p| key(&entries[p as usize - 1]) < i).unwrap_or(list.len());
            list.insert(at, n);
        } else if t != ObjType::Others {
            Rc::make_mut(&mut self.lists).entry(t).or_default().insert(0, n);
            if t == ObjType::Dest && matches!(info, Ident::Name(_)) {
                self.dest_names += 1;
            }
        }
        n
    }

    pub fn new_objnum(&mut self) -> i32 {
        self.create(ObjType::Others, Ident::Num(0))
    }

    /// An object of a counted type (raw object, form, image), numbered by its count.
    pub fn create_counted(&mut self, t: ObjType) -> i32 {
        let c = self.counts.entry(t).or_default();
        *c += 1;
        let c = *c;
        self.create(t, Ident::Num(c))
    }

    pub fn find(&self, t: ObjType, info: &Ident) -> Option<i32> {
        self.index.get(&(t, info.clone())).copied()
    }

    /// `get_obj`: finds the object, creating it when it does not exist yet.
    pub fn get(&mut self, t: ObjType, info: Ident) -> i32 {
        match self.find(t, &info) {
            Some(n) => n,
            None => self.create(t, info),
        }
    }

    pub fn in_list(&self, t: ObjType, n: i32) -> bool {
        self.lists.get(&t).is_some_and(|l| l.contains(&n))
    }

    pub fn list(&self, t: ObjType) -> Vec<i32> {
        self.lists.get(&t).cloned().unwrap_or_default()
    }

    pub fn info_num(&self, n: i32) -> i32 {
        match self.entry(n).map(|e| &e.info) {
            Some(Ident::Num(i)) => *i,
            _ => 0,
        }
    }

    pub fn info(&self, n: i32) -> Option<&Ident> {
        self.entry(n).map(|e| &e.info)
    }

    pub fn obj_type(&self, n: i32) -> Option<ObjType> {
        self.entry(n).map(|e| e.typ)
    }

    pub fn is_scheduled(&self, n: i32) -> bool {
        self.entry(n).is_some_and(|e| e.status != Status::Fresh)
    }

    pub fn is_written(&self, n: i32) -> bool {
        self.entry(n).is_some_and(|e| e.status == Status::Written)
    }

    pub fn schedule(&mut self, n: i32) {
        if let Some(e) = self.entry_mut(n)
            && e.status == Status::Fresh
        {
            e.status = Status::Scheduled;
        }
    }

    pub fn set_raw(&mut self, n: i32, raw: RawObj) {
        if let Some(e) = self.entry_mut(n) {
            e.aux = Aux::Raw(raw);
        }
    }

    pub fn raw(&self, n: i32) -> Option<&RawObj> {
        match self.entry(n).map(|e| &e.aux) {
            Some(Aux::Raw(r)) => Some(r),
            _ => None,
        }
    }

    pub fn raw_has_data(&self, n: i32) -> bool {
        self.raw(n).is_some()
    }

    pub fn clobber_raw(&mut self, n: i32) {
        if let Some(Entry { aux: Aux::Raw(r), .. }) = self.entry_mut(n) {
            r.data = None;
            r.stream_attr = None;
        }
    }

    pub fn set_xform(&mut self, n: i32, x: XForm) {
        if let Some(e) = self.entry_mut(n) {
            e.aux = Aux::XForm(Box::new(x));
        }
    }

    pub fn xform(&self, n: i32) -> Option<&XForm> {
        match self.entry(n).map(|e| &e.aux) {
            Some(Aux::XForm(x)) => Some(x),
            _ => None,
        }
    }

    pub fn xform_mut(&mut self, n: i32) -> Option<&mut XForm> {
        match self.entry_mut(n).map(|e| &mut e.aux) {
            Some(Aux::XForm(x)) => Some(x),
            _ => None,
        }
    }

    pub fn xform_dims(&self, n: i32) -> Dims {
        match self.xform(n) {
            Some(x) => Dims { width: x.content.width, height: x.content.height, depth: x.content.depth },
            None => Dims { width: 0, height: 0, depth: 0 },
        }
    }

    pub fn set_ximage(&mut self, n: i32, image: (crate::image::ImageInfo, Option<TokList>), dims: Dims) {
        if let Some(e) = self.entry_mut(n) {
            e.aux = Aux::XImage(Box::new(XImage { info: image.0, dims, attr: image.1 }));
        }
    }

    pub fn ximage(&self, n: i32) -> Option<&XImage> {
        match self.entry(n).map(|e| &e.aux) {
            Some(Aux::XImage(x)) => Some(x),
            _ => None,
        }
    }

    pub fn ximage_mut(&mut self, n: i32) -> Option<&mut XImage> {
        match self.entry_mut(n).map(|e| &mut e.aux) {
            Some(Aux::XImage(x)) => Some(x),
            _ => None,
        }
    }

    pub fn ximage_dims(&self, n: i32) -> Dims {
        self.ximage(n).map_or(Dims { width: 0, height: 0, depth: 0 }, |x| x.dims.clone())
    }

    /// Whether an annotation or destination object already has its node.
    pub fn annot_set(&self, n: i32) -> bool {
        self.entry(n).is_some_and(|e| matches!(e.aux, Aux::Set))
    }

    pub fn dest_set(&self, n: i32) -> bool {
        self.annot_set(n)
    }

    pub fn mark_set(&mut self, n: i32) {
        if let Some(e) = self.entry_mut(n) {
            e.aux = Aux::Set;
        }
    }

    /// The object-stream bookkeeping of `pdf_begin_obj` and `pdf_begin_dict`.
    pub fn begin_obj(&mut self, n: i32, level: i32) {
        self.in_os = level > 0 && self.os_enable && self.objcompresslevel >= level;
        if self.in_os {
            if self.os_cur == 0 {
                self.os_cur = self.new_objnum();
                self.obj_ptr -= 1;
                self.os_count += 1;
                self.os_idx = 0;
            } else {
                self.os_idx += 1;
            }
        }
        if let Some(e) = self.entry_mut(n) {
            e.status = Status::Written;
        }
    }

    pub fn end_obj(&mut self) {
        if self.in_os && self.os_idx == PDF_OS_MAX_OBJS - 1 {
            self.os_cur = 0;
        }
    }

    /// How many objects went into object streams, for the statistics.
    pub fn compressed(&self) -> i32 {
        if self.os_count == 0 { 0 } else { (self.os_count - 1) * PDF_OS_MAX_OBJS + self.os_idx + 1 }
    }
}

/// Feeds the state of the PDF backend into a checkpoint hash.
pub(crate) struct StateSink(pub crate::hash::Stream);

impl StateSink {
    pub fn int(&mut self, x: i64) {
        self.0.push(x as u64);
    }

    pub fn bytes(&mut self, b: &[u8]) {
        self.int(b.len() as i64);
        for chunk in b.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.0.push(u64::from_le_bytes(word));
        }
    }

    pub fn toks(&mut self, t: Option<&TokList>) {
        match t {
            None => self.int(-1),
            Some(t) => {
                self.0.push(t.hash.0);
                self.0.push(t.hash.1);
            }
        }
    }

    pub fn ident(&mut self, i: &Ident) {
        match i {
            Ident::Num(n) => self.int(*n as i64),
            Ident::Name(name) => {
                self.int(-2);
                self.int(name.len() as i64);
                for &c in name {
                    self.int(c as i64);
                }
            }
        }
    }
}

impl PdfObjects {
    pub(crate) fn hash_into(&self, s: &mut StateSink) {
        for x in [self.obj_ptr, self.sys_obj_ptr, self.dest_names, self.objcompresslevel, self.os_cur, self.os_idx] {
            s.int(x as i64);
        }
        s.int(self.os_count as i64);
        s.int(self.os_enable as i64 + 2 * self.in_os as i64);
        let mut counts: Vec<_> = self.counts.iter().map(|(t, c)| (*t as i64, *c)).collect();
        counts.sort();
        for (t, c) in counts {
            s.int(t);
            s.int(c as i64);
        }
        let mut lists: Vec<_> = self.lists.iter().collect();
        lists.sort_by_key(|(t, _)| **t as i32);
        for (t, list) in lists {
            s.int(*t as i64);
            s.int(list.len() as i64);
            for &n in list {
                s.int(n as i64);
            }
        }
        for e in self.entries.iter() {
            s.int(e.typ as i64);
            s.ident(&e.info);
            s.int(e.status as i64);
            match &e.aux {
                Aux::None => s.int(0),
                Aux::Set => s.int(1),
                Aux::Raw(r) => {
                    s.int(2);
                    s.toks(r.data.as_ref());
                    s.toks(r.stream_attr.as_ref());
                    s.int(r.is_stream as i64 + 2 * r.is_file as i64);
                }
                Aux::XForm(x) => {
                    s.int(3);
                    s.toks(x.attr.as_ref());
                    s.toks(x.resources.as_ref());
                    s.0.push(x.content.hash.0);
                    s.0.push(x.content.hash.1);
                }
                Aux::XImage(x) => {
                    s.int(4);
                    let i = &x.info;
                    s.bytes(i.path.as_bytes());
                    s.bytes(i.name.as_bytes());
                    for v in [
                        i.width,
                        i.height,
                        i.x_res,
                        i.y_res,
                        i.rotate,
                        i.pages,
                        i.page,
                        i.color_depth,
                        i.orig_x,
                        i.orig_y,
                    ] {
                        s.int(v as i64);
                    }
                    for b in [i.has_group, i.has_alpha, i.palette, i.png_copyable, i.png_gamma_chunk, i.png_trns] {
                        s.int(b as i64);
                    }
                    s.bytes(format!("{:?}", i.pdf_write).as_bytes());
                    for v in [x.dims.width, x.dims.height, x.dims.depth] {
                        s.int(v as i64);
                    }
                    s.toks(x.attr.as_ref());
                }
            }
        }
    }
}
