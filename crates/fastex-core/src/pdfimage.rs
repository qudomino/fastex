//! What `\pdfximage` learns from a PDF file, as pdfTeX's `read_pdf_info` learns it
//! through xpdf: the page tree navigated by `/Count`, inherited page attributes,
//! named destinations, page boxes and rotation. hayro-syntax does the parsing.

use crate::image::{BOX_ART, BOX_BLEED, BOX_CROP, BOX_MEDIA, BOX_TRIM, ImageError, ImageInfo, PdfRequest, PdfWrite};
use hayro_syntax::Pdf;
use hayro_syntax::object::{Array, Dict, MaybeRef, Number, ObjRef, Object, ObjectIdentifier};
use std::collections::{BTreeMap, HashSet};

pub(crate) fn bp2int(p: f64) -> i32 {
    (p * (6578176.0 / 100.0)).round() as i32
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

impl Rect {
    const LETTER: Rect = Rect { x1: 0.0, y1: 0.0, x2: 612.0, y2: 792.0 };
    const BLANK: Rect = Rect { x1: 0.0, y1: 0.0, x2: 50.0, y2: 50.0 };

    fn clip_to(&mut self, b: &Rect) {
        self.x1 = self.x1.clamp(b.x1, b.x2);
        self.x2 = self.x2.clamp(b.x1, b.x2);
        self.y1 = self.y1.clamp(b.y1, b.y2);
        self.y2 = self.y2.clamp(b.y1, b.y2);
    }
}

/// A resource dictionary merged down the page tree as xpdf merges it: each
/// resource type's entries, by key, as the raw objects found in the file.
type Resources<'a> = BTreeMap<Vec<u8>, ResourceType<'a>>;

#[derive(Clone)]
enum ResourceType<'a> {
    Dict(BTreeMap<Vec<u8>, Entry<'a>>),
    Other(Object<'a>),
}

/// A dictionary value as written in the file: a reference or a direct object.
#[derive(Clone)]
enum Entry<'a> {
    Ref(ObjRef),
    Direct(Object<'a>),
}

impl<'a> From<MaybeRef<Object<'a>>> for Entry<'a> {
    fn from(m: MaybeRef<Object<'a>>) -> Entry<'a> {
        match m {
            MaybeRef::Ref(r) => Entry::Ref(r),
            MaybeRef::NotRef(o) => Entry::Direct(o),
        }
    }
}

#[derive(Clone)]
struct Attrs<'a> {
    media: Rect,
    crop: Rect,
    have_crop: bool,
    bleed: Rect,
    trim: Rect,
    art: Rect,
    rotate: i32,
    resources: Option<Resources<'a>>,
}

impl<'a> Attrs<'a> {
    fn blank() -> Attrs<'a> {
        let b = Rect::BLANK;
        Attrs { media: b, crop: b, have_crop: false, bleed: b, trim: b, art: b, rotate: 0, resources: None }
    }

    fn new(doc: &Doc<'a>, parent: Option<&Attrs<'a>>, dict: &Dict<'a>) -> Attrs<'a> {
        let (mut media, mut crop, mut have_crop, mut rotate) = match parent {
            Some(p) => (p.media, p.crop, p.have_crop, p.rotate),
            None => (Rect::LETTER, Rect { x1: 0.0, y1: 0.0, x2: 0.0, y2: 0.0 }, false, 0),
        };
        if let Some(r) = read_box(dict, b"MediaBox") {
            media = r;
        }
        if let Some(r) = read_box(dict, b"CropBox") {
            crop = r;
            have_crop = true;
        }
        if !have_crop {
            crop = media;
        }
        let bleed = read_box(dict, b"BleedBox").unwrap_or(crop);
        let trim = read_box(dict, b"TrimBox").unwrap_or(crop);
        let art = read_box(dict, b"ArtBox").unwrap_or(crop);
        if let Some(r) = dict.get::<Number>(b"Rotate").and_then(integer) {
            rotate = r as i32;
        }
        rotate = rotate.rem_euclid(360);
        let own = dict.get::<Dict>(b"Resources").map(|d| doc.resources(&d));
        let resources = match (parent.and_then(|p| p.resources.clone()), own) {
            (Some(mut merged), Some(child)) => {
                merged.retain(|_, v| matches!(v, ResourceType::Dict(_)));
                for (key, value) in child {
                    match (merged.get_mut(&key), value) {
                        (Some(ResourceType::Dict(into)), ResourceType::Dict(entries)) => into.extend(entries),
                        (None, v @ ResourceType::Dict(_)) => {
                            merged.insert(key, v);
                        }
                        _ => {}
                    }
                }
                Some(merged)
            }
            (Some(parent), None) => Some(parent),
            (None, own) => own,
        };
        Attrs { media, crop, have_crop, bleed, trim, art, rotate, resources }
    }

    fn clip_boxes(&mut self) {
        let media = self.media;
        for r in [&mut self.crop, &mut self.bleed, &mut self.trim, &mut self.art] {
            r.clip_to(&media);
        }
    }
}

/// An integer object, as xpdf's `isInt`; reals do not count.
fn integer(n: Number) -> Option<i64> {
    let i = n.as_i64();
    (i32::try_from(i).is_ok_and(|v| Number::from_i32(v) == n)).then_some(i)
}

fn read_box(dict: &Dict, key: &[u8]) -> Option<Rect> {
    let array = dict.get::<Array>(key)?;
    let values: Vec<Option<f64>> = array.iter::<Object>().map(|o| number(&o)).collect();
    if values.len() != 4 {
        return None;
    }
    let v: Vec<f64> = values.into_iter().collect::<Option<Vec<_>>>()?.into_iter().map(|x| x.clamp(-1e9, 1e9)).collect();
    Some(Rect { x1: v[0].min(v[2]), y1: v[1].min(v[3]), x2: v[0].max(v[2]), y2: v[1].max(v[3]) })
}

fn number(o: &Object) -> Option<f64> {
    match o {
        Object::Number(n) => Some(n.as_f64()),
        _ => None,
    }
}

fn type_name(o: Option<&Object>) -> &'static str {
    match o {
        None | Some(Object::Null(_)) => "null",
        Some(Object::Boolean(_)) => "boolean",
        Some(Object::Number(n)) if integer(*n).is_some() => "integer",
        Some(Object::Number(_)) => "real",
        Some(Object::String(_)) => "string",
        Some(Object::Name(_)) => "name",
        Some(Object::Array(_)) => "array",
        Some(Object::Dict(_)) => "dictionary",
        Some(Object::Stream(_)) => "stream",
    }
}

struct Doc<'a> {
    pdf: &'a Pdf,
}

impl<'a> Doc<'a> {
    fn fetch(&self, r: ObjRef) -> Option<Object<'a>> {
        self.pdf.xref().get::<Object>(ObjectIdentifier::from(r))
    }

    fn resolve(&self, o: MaybeRef<Object<'a>>) -> Option<Object<'a>> {
        match o {
            MaybeRef::Ref(r) => self.fetch(r),
            MaybeRef::NotRef(o) => Some(o),
        }
    }

    fn resources(&self, dict: &Dict<'a>) -> Resources<'a> {
        let mut out = Resources::new();
        for (key, value) in dict.entries() {
            let Some(value) = self.resolve(value) else { continue };
            let kind = match value {
                Object::Dict(d) => {
                    let entries = d.entries().map(|(k, v)| (k.to_vec(), Entry::from(v))).collect();
                    ResourceType::Dict(entries)
                }
                other => ResourceType::Other(other),
            };
            out.insert(key.to_vec(), kind);
        }
        out
    }

    fn catalog(&self) -> Option<Dict<'a>> {
        self.pdf.xref().get::<Dict>(self.pdf.xref().root_id())
    }

    fn page_count(&self, catalog: &Dict<'a>) -> Option<i32> {
        let root = catalog.get_ref(b"Pages")?;
        let Some(Object::Dict(pages)) = self.fetch(root) else { return None };
        let n = match pages.get::<Number>(b"Count").and_then(integer) {
            Some(n) if n == 0 || n > 50000 => self.count_tree(MaybeRef::Ref(root), &mut HashSet::new()) as i64,
            Some(n) => n,
            None => 1,
        };
        (n >= 0).then_some(n.min(i32::MAX as i64) as i32)
    }

    fn count_tree(&self, node: MaybeRef<Object<'a>>, touched: &mut HashSet<u32>) -> i32 {
        if let MaybeRef::Ref(r) = &node {
            let id = ObjectIdentifier::from(*r).obj_number;
            if !touched.insert(id) {
                return 0;
            }
        }
        let Some(Object::Dict(dict)) = self.resolve(node) else { return 0 };
        let kids = match dict.get_raw::<Object>(b"Kids") {
            Some(MaybeRef::Ref(r)) => {
                if !touched.insert(ObjectIdentifier::from(r).obj_number) {
                    return 0;
                }
                self.fetch(r)
            }
            Some(MaybeRef::NotRef(o)) => Some(o),
            None => None,
        };
        match kids {
            Some(Object::Array(kids)) => {
                let mut n: i32 = 0;
                for kid in kids.raw_iter() {
                    n = n.saturating_add(self.count_tree(kid, touched));
                }
                n
            }
            _ => 1,
        }
    }

    /// Page `pg` (from 1) as xpdf's `loadPage2` finds it: its object and attributes,
    /// or no object and blank attributes when the tree is broken on the way.
    fn page(&self, catalog: &Dict<'a>, pg: i32, count: i32) -> (Option<ObjectIdentifier>, Attrs<'a>, Option<Dict<'a>>) {
        let Some(root) = catalog.get_ref(b"Pages") else { return (None, Attrs::blank(), None) };
        let mut node = (ObjectIdentifier::from(root), count);
        let mut rel = pg - 1;
        let mut parent: Option<Attrs<'a>> = None;
        let mut ancestors = Vec::new();
        loop {
            let blank = (None, Attrs::blank(), None);
            if rel >= node.1 || ancestors.contains(&node.0) {
                return blank;
            }
            let Some(Object::Dict(dict)) = self.pdf.xref().get::<Object>(node.0) else { return blank };
            let mut attrs = Attrs::new(self, parent.as_ref(), &dict);
            let Some(kids) = dict.get::<Array>(b"Kids") else {
                let valid = |key: &[u8]| match dict.get_raw::<Object>(key) {
                    None | Some(MaybeRef::Ref(_)) => true,
                    Some(MaybeRef::NotRef(o)) => matches!(o, Object::Array(_) | Object::Null(_)),
                };
                if !valid(b"Annots") || !valid(b"Contents") {
                    return blank;
                }
                attrs.clip_boxes();
                return (Some(node.0), attrs, Some(dict));
            };
            ancestors.push(node.0);
            let mut next = None;
            for kid in kids.raw_iter() {
                let MaybeRef::Ref(r) = kid else { continue };
                let Some(Object::Dict(k)) = self.fetch(r) else { continue };
                let count = k.get::<Number>(b"Count").and_then(integer).unwrap_or(1) as i32;
                if rel < count {
                    next = Some((ObjectIdentifier::from(r), count));
                    break;
                }
                rel -= count;
            }
            let Some(n) = next else { return blank };
            node = n;
            parent = Some(attrs);
        }
    }

    fn find_page(&self, catalog: &Dict<'a>, target: ObjectIdentifier, count: i32) -> i32 {
        (1..=count).find(|&pg| self.page(catalog, pg, count).0 == Some(target)).unwrap_or(0)
    }

    fn find_dest(&self, catalog: &Dict<'a>, name: &[u8]) -> Option<Object<'a>> {
        if let Some(dests) = catalog.get::<Dict>(b"Dests")
            && let Some(found) = dests.get::<Object>(name).filter(|o| !matches!(o, Object::Null(_)))
        {
            return Some(found);
        }
        let tree = catalog.get::<Dict>(b"Names")?.get_raw::<Object>(b"Dests")?;
        self.find_in_tree(Entry::from(tree), name, &mut HashSet::new())
    }

    fn find_in_tree(&self, node: Entry<'a>, name: &[u8], touched: &mut HashSet<u32>) -> Option<Object<'a>> {
        let tree = match node {
            Entry::Ref(r) if !touched.insert(r.obj_number) => return None,
            Entry::Ref(r) => self.fetch(r),
            Entry::Direct(o) => Some(o),
        };
        let Some(Object::Dict(tree)) = tree else { return None };
        if let Some(names) = tree.get::<Array>(b"Names") {
            let entries: Vec<Option<Object>> = names.iter::<Object>().map(Some).collect();
            for pair in entries.chunks(2) {
                let Some(Object::String(key)) = &pair[0] else { continue };
                match name.cmp(key.as_bytes()) {
                    std::cmp::Ordering::Equal => {
                        return pair.get(1).cloned().flatten().filter(|o| !matches!(o, Object::Null(_)));
                    }
                    std::cmp::Ordering::Less => return None,
                    std::cmp::Ordering::Greater => {}
                }
            }
            return None;
        }
        for kid in tree.get::<Array>(b"Kids")?.raw_iter() {
            let kid = Entry::from(kid);
            let resolved = match &kid {
                Entry::Ref(r) => self.fetch(*r),
                Entry::Direct(o) => Some(o.clone()),
            };
            let Some(Object::Dict(k)) = resolved else { continue };
            let Some(limits) = k.get::<Array>(b"Limits") else { continue };
            let limits: Vec<Object> = limits.iter::<Object>().collect();
            let Some(Object::String(low)) = limits.first() else { continue };
            if name < low.as_bytes() {
                continue;
            }
            if let Some(Object::String(high)) = limits.get(1)
                && name <= high.as_bytes()
            {
                return self.find_in_tree(kid, name, touched);
            }
        }
        None
    }
}

/// The page a destination points at, as xpdf's `LinkDest` reads it; `None` when
/// the destination is malformed.
enum DestPage {
    Ref(ObjectIdentifier),
    Number,
}

fn dest_page(dest: Object) -> Option<DestPage> {
    let array = match dest {
        Object::Array(a) => a,
        Object::Dict(d) => d.get::<Array>(b"D")?,
        _ => return None,
    };
    let raw: Vec<MaybeRef<Object>> = array.raw_iter().collect();
    let items: Vec<Object> = array.iter::<Object>().collect();
    if raw.len() < 2 {
        return None;
    }
    let page = match &raw[0] {
        MaybeRef::Ref(r) => DestPage::Ref(ObjectIdentifier::from(*r)),
        MaybeRef::NotRef(Object::Number(n)) if integer(*n).is_some() => DestPage::Number,
        _ => return None,
    };
    let Some(Object::Name(kind)) = items.get(1) else { return None };
    let number_or_null = |i: usize| matches!(items.get(i), None | Some(Object::Number(_)) | Some(Object::Null(_)));
    let ok = match kind.as_ref() {
        b"XYZ" => number_or_null(2) && number_or_null(3) && number_or_null(4),
        b"Fit" | b"FitB" => true,
        b"FitH" | b"FitV" | b"FitBH" | b"FitBV" => items.len() >= 3,
        b"FitR" => items.len() >= 6,
        _ => false,
    };
    ok.then_some(page)
}

/// The PDF version in the header, read as xpdf reads it with `atof`.
fn header_version(data: &[u8]) -> f64 {
    let head = &data[..data.len().min(1024)];
    let Some(at) = head.windows(5).position(|w| w == b"%PDF-").filter(|&i| i < 1024 - 5) else { return 0.0 };
    let rest = &head[at + 5..];
    let token: Vec<u8> = rest.iter().copied().take_while(|b| !b" \t\n\r".contains(b)).collect();
    let text = String::from_utf8_lossy(&token);
    let end = text
        .char_indices()
        .scan(false, |dot, (i, c)| match c {
            '0'..='9' => Some(i + 1),
            '.' if !*dot => {
                *dot = true;
                Some(i + 1)
            }
            _ => None,
        })
        .last()
        .unwrap_or(0);
    text[..end].parse::<f64>().unwrap_or(0.0)
}

fn fail<T>(m: impl Into<String>) -> Result<T, ImageError> {
    Err(ImageError::Fail(m.into()))
}

pub(crate) fn read(data: &[u8], mut info: ImageInfo, req: &PdfRequest) -> Result<ImageInfo, ImageError> {
    let Ok(pdf) = Pdf::new(data.to_vec()) else { return fail("xpdf: reading PDF image failed") };
    let doc = Doc { pdf: &pdf };
    let Some(catalog) = doc.catalog() else { return fail("xpdf: reading PDF image failed") };
    let Some(count) = doc.page_count(&catalog) else { return fail("xpdf: reading PDF image failed") };
    let mut warning = None;
    let found = header_version(data) as f32;
    let wanted = req.version_wanted.0 as f32 + req.version_wanted.1 as f32 * 0.1;
    if found > wanted + 0.01 {
        let msg = format!("PDF inclusion: found PDF version <{found:.1}>, but at most version <{wanted:.1}> allowed");
        match req.errorlevel {
            e if e > 0 => return fail(msg),
            0 => warning = Some(msg),
            _ => {}
        }
    }
    let failed = |m: String, warning: Option<String>| match warning {
        Some(w) => Err(ImageError::WarnThenFail(w, m)),
        None => Err(ImageError::Fail(m)),
    };
    info.pages = count;
    let page = match req.named {
        Some(name) => {
            let dest = doc.find_dest(&catalog, name.as_bytes()).and_then(dest_page);
            match dest {
                None => return failed(format!("PDF inclusion: invalid destination <{name}>"), warning),
                Some(DestPage::Number) => {
                    return failed(format!("PDF inclusion: destination is not a page <{name}>"), warning);
                }
                Some(DestPage::Ref(target)) => match doc.find_page(&catalog, target, count) {
                    0 => return failed(format!("PDF inclusion: destination is not a page <{name}>"), warning),
                    n => n,
                },
            }
        }
        None if req.page <= 0 || req.page > count => {
            return failed(format!("PDF inclusion: required page does not exist <{count}>"), warning);
        }
        None => req.page,
    };
    info.page = page;
    let (_, attrs, dict) = doc.page(&catalog, page, count);
    let b = match req.pagebox {
        BOX_MEDIA => attrs.media,
        BOX_CROP => attrs.crop,
        BOX_BLEED => attrs.bleed,
        BOX_TRIM => attrs.trim,
        BOX_ART => attrs.art,
        n => return failed(format!("PDF inclusion: unknown value of pagebox spec ({n})"), warning),
    };
    let c_float = |v: f64| v as f32 as f64;
    info.orig_x = bp2int(c_float(b.x1.min(b.x2)));
    info.width = bp2int(c_float((b.x2 - b.x1).abs()));
    info.orig_y = bp2int(c_float(b.y1.min(b.y2)));
    info.height = bp2int(c_float((b.y2 - b.y1).abs()));
    info.rotate = attrs.rotate;
    let media = attrs.media;
    let (left, right) = (b.x1 - media.x1, media.x2 - b.x2);
    let (bottom, top) = (b.y1 - media.y1, media.y2 - b.y2);
    let (left, top) = match attrs.rotate {
        90 => (bottom, left),
        180 => (right, bottom),
        270 => (top, right),
        _ => (left, top),
    };
    (info.left, info.top) = (bp2int(left), bp2int(top));
    let group = dict.as_ref().and_then(|d| d.get::<Object>(b"Group")).filter(|o| !matches!(o, Object::Null(_)));
    info.has_group = group.is_some();
    info.pdf_write = write_steps(&doc, &attrs, dict.as_ref(), group.as_ref());
    match warning {
        Some(w) => Err(ImageError::Warn(w, Box::new(info))),
        None => Ok(info),
    }
}

/// What pdfTeX's `write_epdf` reports when it copies the page, in order.
fn write_steps(doc: &Doc, attrs: &Attrs, dict: Option<&Dict>, group: Option<&Object>) -> Vec<PdfWrite> {
    let mut steps = Vec::new();
    if attrs.rotate != 0 && attrs.rotate % 90 == 0 {
        steps.push(PdfWrite::Print(format!(", page is rotated {} degrees", attrs.rotate)));
    }
    if let Some(Some(MaybeRef::NotRef(o))) = dict.map(|d| d.get_raw::<Object>(b"Metadata"))
        && !matches!(o, Object::Null(_))
    {
        steps.push(PdfWrite::Warn("PDF inclusion: /Metadata must be indirect object".into()));
    }
    if let Some(g) = group {
        steps.push(PdfWrite::PageGroup { is_dict: matches!(g, Object::Dict(_)) });
    }
    let Some(resources) = &attrs.resources else {
        steps.push(PdfWrite::Warn(
            "PDF inclusion: /Resources missing. 'This practice is not recommended' (PDF Ref)".into(),
        ));
        return steps;
    };
    for (key, value) in resources {
        let name = String::from_utf8_lossy(key);
        match (key.as_slice(), value) {
            (b"Font", ResourceType::Dict(fonts)) => {
                for font in fonts.values() {
                    match font {
                        Entry::Ref(r) => steps.extend(replaceable_font(doc, *r).map(PdfWrite::ReplaceFont)),
                        Entry::Direct(Object::Dict(_)) => {}
                        Entry::Direct(o) => {
                            steps.push(PdfWrite::Fail(format!(
                                "PDF inclusion: invalid font in reference type <{}>",
                                type_name(Some(o))
                            )));
                            return steps;
                        }
                    }
                }
            }
            (b"Font", ResourceType::Other(o)) => {
                steps.push(PdfWrite::Fail(format!(
                    "PDF inclusion: invalid font resources dict type <{}>",
                    type_name(Some(o))
                )));
                return steps;
            }
            (b"ProcSet", _) => {}
            (b"Subtype", ResourceType::Other(Object::Name(_))) => {}
            (b"Subtype", other) => steps.push(PdfWrite::Warn(format!(
                "PDF inclusion: Subtype in Resources dict is not a name (key 'Subtype', type <{}>); ignored.",
                resource_type_name(other)
            ))),
            (_, ResourceType::Dict(_)) => {}
            (_, ResourceType::Other(o)) => steps.push(PdfWrite::Warn(format!(
                "PDF inclusion: invalid other resource which is no dict (key '{name}', type <{}>); ignored.",
                type_name(Some(o))
            ))),
        }
    }
    steps
}

fn resource_type_name(r: &ResourceType) -> &'static str {
    match r {
        ResourceType::Dict(_) => "dictionary",
        ResourceType::Other(o) => type_name(Some(o)),
    }
}

/// The base name of a font that pdfTeX would replace by its own copy if its map
/// knows it: an embedded Type 1 font, as `copyFont` selects them.
fn replaceable_font(doc: &Doc, font: ObjRef) -> Option<String> {
    let Some(Object::Dict(font)) = doc.fetch(font) else { return None };
    let Some(Object::Name(subtype)) = font.get::<Object>(b"Subtype") else { return None };
    if subtype.as_ref() != b"Type1" {
        return None;
    }
    let Some(Object::Name(base)) = font.get::<Object>(b"BaseFont") else { return None };
    let Some(MaybeRef::Ref(desc)) = font.get_raw::<Object>(b"FontDescriptor") else { return None };
    let Some(Object::Dict(desc)) = doc.fetch(desc) else { return None };
    let type1 = matches!(desc.get::<Object>(b"FontFile"), Some(Object::Stream(_)));
    let type1c = match desc.get::<Object>(b"FontFile3") {
        Some(Object::Stream(s)) => {
            matches!(s.dict().get::<Object>(b"Subtype"), Some(Object::Name(n)) if n.as_ref() == b"Type1C")
        }
        _ => false,
    };
    (type1 || type1c).then(|| String::from_utf8_lossy(base.as_ref()).into_owned())
}
