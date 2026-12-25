//! pdfTeX's cross-reference table, kept without writing a file: object numbers are
//! handed out exactly as pdfTeX hands them out, so `\pdflastobj` and its relatives
//! report the same numbers.

use crate::hash::{Domain, H128, Stream};
use crate::node::{BoxNode, Span, from_same_places};
use crate::pdfwhatsit::Dims;
use crate::token::TokList;
use fastex_display::Page;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use std::cell::{Cell, OnceCell, RefCell};
use std::hash::BuildHasher;
use std::rc::Rc;
use std::sync::Arc;

pub const MAX_HALFWORD: i32 = 0xFFF_FFFF;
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

#[derive(Clone, Debug)]
pub enum Written {
    Raw(Rc<RawObj>),
    Form(Arc<Page>),
}

/// Raw objects and forms in the order in which they were written, with their numbers.
pub type WrittenObjects = Vec<(i32, Written)>;

#[derive(Clone)]
pub struct XForm {
    pub attr: Option<TokList>,
    pub resources: Option<TokList>,
    pub content: Rc<BoxNode>,
    pub display: Option<Arc<Page>>,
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

impl Entry {
    fn is_made(&self) -> bool {
        matches!(self.aux, Aux::Set)
    }

    /// What made it, if that is on record and nothing has been done with it since.
    fn made_by(&self) -> Option<MadeObject> {
        match (self.typ, &self.aux) {
            _ if self.status != Status::Fresh => None,
            (ObjType::Others, Aux::None) => Some(MadeObject::Link),
            (ObjType::Obj, Aux::None) => Some(MadeObject::Raw(None)),
            (ObjType::Obj, Aux::Raw(raw)) => Some(MadeObject::Raw(Some(raw.clone()))),
            _ => None,
        }
    }

    /// Whether two objects of equal hashes, if they are forms, show the same places.
    fn shows_same_places(&self, other: &Entry, same_place: &impl Fn(Span, Span) -> bool) -> bool {
        let (Aux::XForm(a), Aux::XForm(b)) = (&self.aux, &other.aux) else { return true };
        Rc::ptr_eq(&a.content, &b.content) || from_same_places(&a.content.list, &b.content.list, same_place)
    }
}

const BLOCK: usize = 64;

#[derive(Clone)]
struct Block<T> {
    entries: Vec<T>,
    hash: OnceCell<H128>,
}

impl<T> Default for Block<T> {
    fn default() -> Self {
        Block { entries: Vec::new(), hash: OnceCell::new() }
    }
}

/// A block of a [`Table`].
type Objects = Block<Entry>;

impl Objects {
    fn hash(&self) -> H128 {
        *self.hash.get_or_init(|| {
            let mut s = StateSink(Stream::new(Domain::Pdf));
            self.entries.iter().for_each(|e| e.hash_into(&mut s));
            s.0.finish()
        })
    }
}

/// A list in blocks that its copies share until one of them changes.
#[derive(Clone)]
struct Shared<T> {
    blocks: Vec<Rc<Block<T>>>,
}

impl<T> Default for Shared<T> {
    fn default() -> Self {
        Shared { blocks: Vec::new() }
    }
}

impl<T: Clone> Shared<T> {
    fn filled(value: T, blocks: usize) -> Shared<T> {
        let block = Rc::new(Block { entries: vec![value; BLOCK], hash: OnceCell::new() });
        Shared { blocks: vec![block; blocks] }
    }

    fn len(&self) -> usize {
        self.blocks.last().map_or(0, |last| (self.blocks.len() - 1) * BLOCK + last.entries.len())
    }

    fn get(&self, i: usize) -> Option<&T> {
        self.blocks.get(i / BLOCK)?.entries.get(i % BLOCK)
    }

    fn get_mut(&mut self, i: usize) -> Option<&mut T> {
        self.get(i)?;
        let block = Rc::make_mut(&mut self.blocks[i / BLOCK]);
        block.hash.take();
        block.entries.get_mut(i % BLOCK)
    }

    fn push(&mut self, value: T) {
        if self.blocks.last().is_none_or(|b| b.entries.len() == BLOCK) {
            self.blocks.push(Rc::default());
        }
        let block = Rc::make_mut(self.blocks.last_mut().expect("a block with room"));
        block.hash.take();
        block.entries.push(value);
    }

    fn iter(&self) -> impl Iterator<Item = &T> {
        self.blocks.iter().flat_map(|b| &b.entries)
    }
}

/// The objects by number, from 1.
#[derive(Clone, Default)]
pub struct Table {
    objects: Shared<Entry>,
}

impl Table {
    fn get(&self, n: i32) -> Option<&Entry> {
        self.objects.get(usize::try_from(n).ok()?.checked_sub(1)?)
    }

    fn get_mut(&mut self, n: i32) -> Option<&mut Entry> {
        self.objects.get_mut(usize::try_from(n).ok()?.checked_sub(1)?)
    }

    fn push(&mut self, e: Entry) {
        self.objects.push(e);
    }

    pub fn hash(&self) -> H128 {
        let mut s = Stream::new(Domain::Pdf);
        for block in &self.objects.blocks {
            let h = block.hash();
            s.push(h.0);
            s.push(h.1);
        }
        s.finish()
    }

    /// The objects that this table and `other`, which has as many, do not agree about. The
    /// hash of a form leaves out where in the source its content comes from, which
    /// `same_place` compares.
    pub fn differing(&self, other: &Table, same_place: &impl Fn(Span, Span) -> bool) -> Differing {
        let mut found = Differing::default();
        for (i, (a, b)) in self.objects.blocks.iter().zip(&other.objects.blocks).enumerate() {
            if Rc::ptr_eq(a, b) {
                continue;
            }
            let same = a.hash() == b.hash();
            for (j, (a, b)) in a.entries.iter().zip(&b.entries).enumerate() {
                let n = (i * BLOCK + j + 1) as i32;
                if !same && a.hash() != b.hash() {
                    found.add(n, a, b);
                } else if !a.shows_same_places(b, same_place) {
                    found.numbers.push(n);
                }
            }
        }
        found
    }

    /// This table with what `other` holds for the objects in `differing`. Blocks patched
    /// before are taken from `patched`, so that tables which shared them still do.
    pub fn with(&self, differing: &Differing, other: &Table, patched: &mut Patched) -> Table {
        let mut table = self.clone();
        for numbers in differing.numbers.chunk_by(|a, b| (a - 1) as usize / BLOCK == (b - 1) as usize / BLOCK) {
            let block = &mut table.objects.blocks[(numbers[0] - 1) as usize / BLOCK];
            let original = block.clone();
            let entry = patched.0.entry(Rc::as_ptr(&original)).or_insert_with(|| {
                let mut new = Block { entries: original.entries.clone(), hash: OnceCell::new() };
                for &n in numbers {
                    new.entries[(n - 1) as usize % BLOCK] = other.get(n).expect("tables of one length").clone();
                }
                (original, Rc::new(new))
            });
            *block = entry.1.clone();
        }
        table
    }
}

/// The blocks that [`Table::with`] has replaced, by address, each kept alive beside its
/// replacement.
#[derive(Default)]
pub struct Patched(FxHashMap<*const Objects, (Rc<Objects>, Rc<Objects>)>);

const FREE: i32 = 0;

/// Finds the number of the latest object of each type and identity in a [`Table`]. It is a
/// hash table of these numbers, at most half full.
#[derive(Clone, Default)]
struct Index {
    slots: Shared<i32>,
    used: usize,
}

impl Index {
    /// The slot of the object, or the free one where it belongs.
    fn slot(&self, table: &Table, t: ObjType, info: &Ident) -> usize {
        let start = FxBuildHasher.hash_one((t, info)) as usize;
        let mut slots = (0..self.slots.len()).map(|i| start.wrapping_add(i) % self.slots.len());
        let belongs = |&i: &usize| {
            let n = self.number(i);
            n == FREE || table.get(n).is_some_and(|e| e.typ == t && e.info == *info)
        };
        slots.find(belongs).expect("half of the slots are free")
    }

    fn number(&self, slot: usize) -> i32 {
        *self.slots.get(slot).expect("a slot of the index")
    }

    fn find(&self, table: &Table, t: ObjType, info: &Ident) -> Option<i32> {
        if self.used == 0 {
            return None;
        }
        Some(self.number(self.slot(table, t, info))).filter(|&n| n != FREE)
    }

    fn insert(&mut self, table: &Table, n: i32) {
        if 2 * (self.used + 1) > self.slots.len() {
            let blocks = (2 * self.slots.blocks.len()).max(1);
            let smaller = std::mem::replace(&mut self.slots, Shared::filled(FREE, blocks));
            self.used = 0;
            smaller.iter().filter(|&&n| n != FREE).for_each(|&n| self.put(table, n));
        }
        self.put(table, n);
    }

    fn put(&mut self, table: &Table, n: i32) {
        let e = table.get(n).expect("the object is in the table");
        let slot = self.slots.get_mut(self.slot(table, e.typ, &e.info)).expect("a slot of the index");
        self.used += usize::from(*slot == FREE);
        *slot = n;
    }
}

/// How a run used its objects. What it used is named so that it can be told which
/// differences between two tables the run would have noticed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ObjectUse {
    /// It read or changed the object with this number.
    Entry(i32),
    /// It looked up the number of an object.
    Number(ObjType, Ident),
    /// It made sure that there is such an object.
    Existence(ObjType, Ident),
    /// It asked whether such an object has been made, and not just referred to.
    Made(ObjType, Ident),
    /// It went through all objects of this type.
    Members(ObjType),
    /// It went through those of them that were referred to but never made.
    Missing(ObjType),
}

/// The object of a name in one of two tables.
#[derive(Clone, Copy)]
struct Named {
    number: i32,
    made: bool,
}

/// The objects about which two tables differ.
#[derive(Default)]
pub struct Differing {
    numbers: Vec<i32>,
    /// Each of them in the one table and in the other.
    by_name: FxHashMap<(ObjType, Ident), [Option<Named>; 2]>,
    types: FxHashSet<ObjType>,
    types_missing: FxHashSet<ObjType>,
}

impl Differing {
    fn add(&mut self, n: i32, a: &Entry, b: &Entry) {
        self.numbers.push(n);
        for (table, e) in [a, b].into_iter().enumerate() {
            self.by_name.entry((e.typ, e.info.clone())).or_default()[table] =
                Some(Named { number: n, made: e.is_made() });
            self.types.insert(e.typ);
            if !e.is_made() {
                self.types_missing.insert(e.typ);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.numbers.is_empty()
    }

    /// The uses by which a run could go another way with the one table than with the other.
    pub fn telling_uses(&self) -> impl Iterator<Item = ObjectUse> + '_ {
        let names = self.by_name.iter();
        let numbers = names.clone().filter(|(_, [a, b])| a.map(|a| a.number) != b.map(|b| b.number));
        let existing = names.clone().filter(|(_, [a, b])| a.is_some() != b.is_some());
        let made = names.filter(|(_, [a, b])| a.is_some_and(|a| a.made) != b.is_some_and(|b| b.made));
        (self.numbers.iter().map(|&n| ObjectUse::Entry(n)))
            .chain(numbers.map(|((t, info), _)| ObjectUse::Number(*t, info.clone())))
            .chain(existing.map(|((t, info), _)| ObjectUse::Existence(*t, info.clone())))
            .chain(made.map(|((t, info), _)| ObjectUse::Made(*t, info.clone())))
            .chain(self.types.iter().map(|&t| ObjectUse::Members(t)))
            .chain(self.types_missing.iter().map(|&t| ObjectUse::Missing(t)))
    }
}

/// How many objects there were at a place in a run, and how often they had been used.
#[derive(Clone, Copy)]
pub(crate) struct ObjectsBefore {
    pub highest: i32,
    uses: usize,
}

/// An object whose making is on record.
enum MadeObject {
    /// The object of a link, which takes a number and nothing else.
    Link,
    /// One of `\pdfobj`, with its contents unless it is only reserved.
    Raw(Option<RawObj>),
}

/// What a part of a run did with objects that made links, destinations and raw objects. A
/// destination asks whether there is one of its name already.
pub(crate) struct MadeObjects {
    highest_before: i32,
    /// How many raw objects there were before, if it made any.
    raw_before: Option<i32>,
    made: Box<[MadeObject]>,
    /// The destinations asked for, none of which had been made.
    not_made: Box<[ObjectUse]>,
}

impl MadeObjects {
    pub fn is_empty(&self) -> bool {
        self.made.is_empty() && self.not_made.is_empty()
    }

    pub fn has_raw(&self) -> bool {
        self.raw_before.is_some()
    }

    /// The memory that pdfTeX takes for their contents.
    pub fn memory(&self) -> i32 {
        let with_contents = self.made.iter().filter(|o| matches!(o, MadeObject::Raw(Some(_))));
        with_contents.count() as i32 * PDFMEM_OBJ_SIZE
    }
}

/// The objects pdfTeX would have created so far. The tables are shared between
/// clones until one of them changes, so checkpoints copy them lazily.
#[derive(Clone, Default)]
pub struct PdfObjects {
    table: Table,
    /// What has been used since [`PdfObjects::take_uses`] was last called, in a run that
    /// records it.
    uses: Option<RefCell<Vec<ObjectUse>>>,
    uses_ever: Cell<usize>,
    lists: Rc<FxHashMap<ObjType, Vec<i32>>>,
    index: Index,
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

impl PdfObjects {
    pub fn table(&self) -> &Table {
        &self.table
    }

    fn note(&self, used: ObjectUse) {
        if let Some(uses) = &self.uses {
            uses.borrow_mut().push(used);
        }
        self.uses_ever.set(self.uses_ever.get() + 1);
    }

    pub fn record_uses(&mut self) {
        self.uses.get_or_insert_default();
    }

    pub(crate) fn before(&self) -> ObjectsBefore {
        ObjectsBefore { highest: self.sys_obj_ptr, uses: self.uses_ever.get() }
    }

    /// What the run has done with objects since `before`, unless it did more than make links,
    /// destinations without a duplicate and raw objects.
    pub(crate) fn made_since(&self, before: &ObjectsBefore) -> Option<MadeObjects> {
        let used = self.uses_ever.get() - before.uses;
        let uses = self.uses.as_ref().map(RefCell::borrow);
        let uses = match &uses {
            _ if used == 0 => &[],
            Some(uses) => &uses[uses.len().checked_sub(used)?..],
            None => return None,
        };
        let is_new = |used: &&ObjectUse| matches!(used, ObjectUse::Entry(n) if *n > before.highest);
        let not_made: Box<[ObjectUse]> = uses.iter().filter(|used| !is_new(used)).cloned().collect();
        if !not_made.iter().all(|used| self.is_not_made(used)) {
            return None;
        }
        let made: Box<[MadeObject]> =
            (before.highest + 1..=self.sys_obj_ptr).map(|n| self.table.get(n)?.made_by()).collect::<Option<_>>()?;
        let raw = made.iter().filter(|o| matches!(o, MadeObject::Raw(_))).count() as i32;
        Some(MadeObjects {
            highest_before: before.highest,
            raw_before: (raw > 0).then(|| self.count(ObjType::Obj) - raw),
            made,
            not_made,
        })
    }

    fn count(&self, t: ObjType) -> i32 {
        self.counts.get(&t).copied().unwrap_or(0)
    }

    fn is_not_made(&self, used: &ObjectUse) -> bool {
        let ObjectUse::Made(t, info) = used else { return false };
        !self.made(*t, info)
    }

    /// Whether what `then` describes would happen again, with the same numbers.
    pub(crate) fn would_make_same(&self, then: &MadeObjects) -> bool {
        (then.made.is_empty() || then.highest_before == self.sys_obj_ptr)
            && then.raw_before.is_none_or(|n| n == self.count(ObjType::Obj))
            && then.not_made.iter().all(|used| self.is_not_made(used))
    }

    /// Does what `then` describes. Returns the number of the last link it makes, if any.
    pub(crate) fn make_again(&mut self, then: &MadeObjects) -> Option<i32> {
        then.not_made.iter().for_each(|used| self.note(used.clone()));
        let mut last_link = None;
        for object in &then.made {
            match object {
                MadeObject::Link => last_link = Some(self.new_objnum()),
                MadeObject::Raw(raw) => {
                    let n = self.create_counted(ObjType::Obj);
                    raw.iter().for_each(|raw| self.set_raw(n, raw.clone()));
                }
            }
        }
        last_link
    }

    /// What has been used since the last call, without repetitions.
    pub fn take_uses(&mut self) -> Vec<ObjectUse> {
        let mut uses = self.uses.as_mut().map(|uses| std::mem::take(uses.get_mut())).unwrap_or_default();
        let mut seen = FxHashSet::default();
        uses.retain(|used| seen.insert(used.clone()));
        uses
    }

    fn entry(&self, n: i32) -> Option<&Entry> {
        self.note(ObjectUse::Entry(n));
        self.table.get(n)
    }

    fn entry_mut(&mut self, n: i32) -> Option<&mut Entry> {
        self.note(ObjectUse::Entry(n));
        self.table.get_mut(n)
    }

    /// `pdf_create_obj`: a new object of type `t` identified by `info`.
    pub fn create(&mut self, t: ObjType, info: Ident) -> i32 {
        self.sys_obj_ptr += 1;
        self.obj_ptr = self.sys_obj_ptr;
        let n = self.obj_ptr;
        self.table.push(Entry { typ: t, info: info.clone(), status: Status::Fresh, aux: Aux::None });
        self.index.insert(&self.table, n);
        if t == ObjType::Page {
            let table = &self.table;
            let page = |n: i32| match table.get(n).map(|e| &e.info) {
                Some(Ident::Num(i)) => *i,
                _ => 0,
            };
            let list = Rc::make_mut(&mut self.lists).entry(t).or_default();
            let at = list.iter().position(|&p| page(p) < page(n)).unwrap_or(list.len());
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
        self.note(ObjectUse::Number(t, info.clone()));
        self.index.find(&self.table, t, info)
    }

    /// Whether there is an object of this type and name that has been made.
    pub fn is_made(&self, t: ObjType, info: &Ident) -> bool {
        self.note(ObjectUse::Made(t, info.clone()));
        self.made(t, info)
    }

    fn made(&self, t: ObjType, info: &Ident) -> bool {
        self.index.find(&self.table, t, info).is_some_and(|n| self.table.get(n).is_some_and(Entry::is_made))
    }

    /// `get_obj` where nothing depends on the number.
    pub fn refer_to(&mut self, t: ObjType, info: Ident) {
        self.note(ObjectUse::Existence(t, info.clone()));
        if self.index.find(&self.table, t, &info).is_none() {
            self.create(t, info);
        }
    }

    /// `get_obj`: finds the object, creating it when it does not exist yet.
    pub fn get(&mut self, t: ObjType, info: Ident) -> i32 {
        match self.find(t, &info) {
            Some(n) => n,
            None => self.create(t, info),
        }
    }

    pub fn in_list(&self, t: ObjType, n: i32) -> bool {
        self.entry(n).is_some_and(|e| e.typ == t)
    }

    pub fn list(&self, t: ObjType) -> Vec<i32> {
        self.note(ObjectUse::Members(t));
        self.lists.get(&t).cloned().unwrap_or_default()
    }

    /// The pages, destinations or threads that were referred to but never made.
    pub fn missing(&self, t: ObjType) -> Vec<i32> {
        self.note(ObjectUse::Missing(t));
        let made = |n: i32| self.table.get(n).is_some_and(Entry::is_made);
        self.lists.get(&t).into_iter().flatten().copied().filter(|&n| !made(n)).collect()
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
        self.entry(n).is_some_and(Entry::is_made)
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
pub(crate) struct StateSink(pub Stream);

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
    /// Leaves out the table, which has a hash of its own and determines the lists and
    /// the index.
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
    }
}

impl Entry {
    fn hash(&self) -> H128 {
        let mut s = StateSink(Stream::new(Domain::Pdf));
        self.hash_into(&mut s);
        s.0.finish()
    }

    fn hash_into(&self, s: &mut StateSink) {
        s.int(self.typ as i64);
        s.ident(&self.info);
        s.int(self.status as i64);
        match &self.aux {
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
                for v in [i.width, i.height, i.x_res, i.y_res, i.rotate, i.pages, i.page, i.color_depth] {
                    s.int(v as i64);
                }
                for v in [i.orig_x, i.orig_y, i.left, i.top] {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_finds_the_objects_it_had_when_it_was_made() {
        let name = |i: i32| if i % 3 == 0 { Ident::Num(i / 9) } else { Ident::Name(vec![i as u32 / 2]) };
        let types = [ObjType::Dest, ObjType::Page, ObjType::Others];
        let mut objects = PdfObjects::default();
        let mut expected = FxHashMap::default();
        let mut copies = Vec::new();
        for i in 0..5000 {
            let t = types[i as usize % 7 % 3];
            let n = objects.create(t, name(i));
            expected.insert((t, name(i)), n);
            if i % 500 == 0 {
                copies.push((objects.clone(), expected.clone()));
            }
        }
        copies.push((objects, expected));
        for (objects, expected) in &copies {
            for key in (0..5000).flat_map(|i| types.map(|t| (t, name(i)))) {
                assert_eq!(objects.find(key.0, &key.1), expected.get(&key).copied(), "{key:?}");
            }
        }
    }

    #[test]
    fn an_object_changes_few_blocks_of_a_copied_index() {
        let mut objects = PdfObjects::default();
        (0..5000).for_each(|i| _ = objects.create(ObjType::Dest, Ident::Num(i)));
        let copy = objects.clone();
        objects.create(ObjType::Dest, Ident::Num(5000));
        let (before, after) = (&copy.index.slots.blocks, &objects.index.slots.blocks);
        assert_eq!(before.len(), after.len());
        assert_eq!(before.iter().zip(after).filter(|(a, b)| !Rc::ptr_eq(a, b)).count(), 1);
    }
}
