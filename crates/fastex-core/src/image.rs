//! What `\pdfximage` learns from an image file: its type, pixel size and resolution,
//! or for a PDF its page box, rotation and page count, read as pdfTeX's `readimage`
//! (with libpng, its JPEG reader and xpdf) reads them.

use fastex_display::graphics::ImageFormat;
use std::collections::HashMap;

pub const BOX_MEDIA: i32 = 1;
pub const BOX_CROP: i32 = 2;
pub const BOX_BLEED: i32 = 3;
pub const BOX_TRIM: i32 = 4;
pub const BOX_ART: i32 = 5;

#[derive(Clone, Debug)]
pub struct ImageInfo {
    pub format: ImageFormat,
    /// The name kpathsea found, as pdfTeX prints it.
    pub name: String,
    pub path: String,
    /// Pixels for bitmaps; sp for PDF pages.
    pub width: i32,
    pub height: i32,
    pub x_res: i32,
    pub y_res: i32,
    pub rotate: i32,
    pub pages: i32,
    pub page: i32,
    pub color_depth: i32,
    pub orig_x: i32,
    pub orig_y: i32,
    /// For PDF pages: whether the page has a transparency group.
    pub has_group: bool,
    /// For PNG: whether it has an alpha channel.
    pub has_alpha: bool,
    pub palette: bool,
    /// For PNG: whether pdfTeX copies the compressed data instead of re-encoding it,
    /// ignoring the PDF version and gamma settings, which it checks when writing.
    pub png_copyable: bool,
    pub png_gamma_chunk: bool,
    /// For PNG: a tRNS chunk, which pdfTeX turns into an alpha channel when writing.
    pub png_trns: bool,
    /// For PDF pages: the base names of the embedded Type 1 fonts of the page's
    /// resources, which pdfTeX replaces by its own copies when its map knows them.
    pub fonts: Vec<String>,
}

#[derive(Debug)]
pub enum ImageError {
    Fail(String),
    Warn(String, Box<ImageInfo>),
}

fn fail<T>(m: impl Into<String>) -> Result<T, ImageError> {
    Err(ImageError::Fail(m.into()))
}

fn c_round(x: f64) -> i32 {
    x.round() as i32
}

fn bp2int(p: f64) -> i32 {
    c_round(p * (6578176.0 / 100.0))
}

pub fn detect(data: &[u8], name: &str) -> Option<ImageFormat> {
    if data.len() >= 8 {
        if data.starts_with(b"\xFF\xD8") {
            return Some(ImageFormat::Jpeg);
        }
        if data.starts_with(b"\x89PNG\r\n\x1A\n") {
            return Some(ImageFormat::Png);
        }
        if data.starts_with(b"\x97\x4A\x42\x32\x0D\x0A\x1A\x0A") {
            return Some(ImageFormat::Jbig2);
        }
        if data.starts_with(b"%PDF-1.") {
            return Some(ImageFormat::Pdf);
        }
    }
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "jbig2" | "jb2" => Some(ImageFormat::Jbig2),
        "pdf" => Some(ImageFormat::Pdf),
        _ => None,
    }
}

fn blank(format: ImageFormat, name: &str, path: &str) -> ImageInfo {
    ImageInfo {
        format,
        name: name.to_string(),
        path: path.to_string(),
        width: 0,
        height: 0,
        x_res: 0,
        y_res: 0,
        rotate: 0,
        pages: 1,
        page: 1,
        color_depth: 0,
        orig_x: 0,
        orig_y: 0,
        has_group: false,
        has_alpha: false,
        palette: false,
        png_copyable: false,
        png_gamma_chunk: false,
        png_trns: false,
        fonts: Vec::new(),
    }
}

pub struct PdfRequest<'a> {
    pub page: i32,
    pub named: Option<&'a str>,
    pub pagebox: i32,
    pub version_wanted: (i32, i32),
    pub errorlevel: i32,
}

pub fn read(data: &[u8], name: &str, path: &str, pdf: &PdfRequest) -> Result<ImageInfo, ImageError> {
    let Some(format) = detect(data, name) else { return fail("unknown type of image") };
    let mut info = blank(format, name, path);
    match format {
        ImageFormat::Png => png(data, &mut info)?,
        ImageFormat::Jpeg => jpeg(data, &mut info)?,
        ImageFormat::Jbig2 => jbig2(data, &mut info)?,
        ImageFormat::Pdf => return pdf_page(data, info, pdf),
    }
    Ok(info)
}

fn png(data: &[u8], info: &mut ImageInfo) -> Result<(), ImageError> {
    let mut pos = 8;
    let mut seen_header = false;
    let mut copyable = true;
    while pos + 8 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &data[pos + 4..pos + 8];
        let body = data.get(pos + 8..pos + 8 + len).unwrap_or(&[]);
        match kind {
            b"IHDR" if body.len() >= 13 => {
                info.width = u32::from_be_bytes(body[0..4].try_into().unwrap()) as i32;
                info.height = u32::from_be_bytes(body[4..8].try_into().unwrap()) as i32;
                info.color_depth = body[8] as i32;
                copyable &= body[12] == 0 && matches!(body[9], 0 | 2);
                match body[9] {
                    3 => info.palette = true,
                    0 | 2 => {}
                    4 | 6 => info.has_alpha = true,
                    t => return fail(format!("unsupported type of color_type <{t}>")),
                }
                seen_header = true;
            }
            b"pHYs" if body.len() >= 9 && body[8] == 1 => {
                let x = u32::from_be_bytes(body[0..4].try_into().unwrap());
                let y = u32::from_be_bytes(body[4..8].try_into().unwrap());
                info.x_res = c_round(0.0254 * x as f64);
                info.y_res = c_round(0.0254 * y as f64);
            }
            b"gAMA" if body.len() >= 4 => {
                info.png_gamma_chunk = u32::from_be_bytes(body[0..4].try_into().unwrap()) != 100000;
            }
            b"tRNS" => {
                copyable = false;
                info.png_trns = true;
            }
            b"cHRM" | b"iCCP" | b"sBIT" | b"sRGB" | b"bKGD" | b"hIST" | b"sPLT" => copyable = false,
            b"IDAT" | b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    if !seen_header {
        return fail("libpng: internal error");
    }
    info.png_copyable = copyable;
    Ok(())
}

fn exif_resolution(seg: &[u8]) -> (i32, i32) {
    let mut p = 0;
    while p < seg.len() && seg[p] == 0 {
        p += 1;
    }
    let tiff = p;
    let big = match seg.get(p..p + 2) {
        Some(b"MM") => true,
        Some(b"II") => false,
        _ => return (0, 0),
    };
    let rd = |at: usize, n: usize| -> i64 {
        let Some(b) = seg.get(at..at + n) else { return 0 };
        let mut v: i64 = 0;
        if big {
            for &x in b {
                v = (v << 8) | x as i64;
            }
        } else {
            for &x in b.iter().rev() {
                v = (v << 8) | x as i64;
            }
        }
        v
    };
    p += 2;
    if rd(p, 2) != 42 {
        return (0, 0);
    }
    p += 2;
    let ifd = rd(p, 4) as usize;
    p = tiff + ifd;
    let mut fields = rd(p, 2);
    p += 2;
    let (mut xres, mut yres, mut unit) = (72.0f64, 72.0f64, 1.0f64);
    let (mut value, mut num, mut den) = (0i64, 0i64, 0i64);
    while fields > 0 {
        fields -= 1;
        let tag = rd(p, 2);
        let typ = rd(p + 2, 2);
        p += 8;
        match typ {
            1 | 7 => {
                value = *seg.get(p).unwrap_or(&0) as i64;
                p += 4;
            }
            3 => {
                value = rd(p, 2);
                p += 4;
            }
            4 | 9 => {
                value = rd(p, 4);
                p += 4;
            }
            5 | 10 => {
                value = rd(p, 4);
                p += 4;
                let r = tiff + value as usize;
                num = rd(r, 4);
                den = rd(r + 4, 4);
            }
            _ => p += 4,
        }
        match tag {
            282 if den != 0 => xres = (num as i32 / den as i32) as f64,
            283 if den != 0 => yres = (num as i32 / den as i32) as f64,
            296 => match value {
                2 => unit = 1.0,
                3 => unit = 2.54,
                _ => {}
            },
            _ => {}
        }
    }
    ((xres * unit) as i32, (yres * unit) as i32)
}

fn jpeg(data: &[u8], info: &mut ImageInfo) -> Result<(), ImageError> {
    let be16 = |at: usize| -> i32 { data.get(at..at + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as i32) };
    if be16(0) != 0xFFD8 {
        return fail("reading JPEG image failed (no JPEG header found)");
    }
    match be16(2) {
        0xFFE0 => {
            if data.get(6..11) == Some(b"JFIF\0") {
                let units = data.get(13).copied().unwrap_or(0);
                let (x, y) = (be16(14), be16(16));
                (info.x_res, info.y_res) = match units {
                    1 => (x, y),
                    2 => ((x as f64 * 2.54) as i32, (y as f64 * 2.54) as i32),
                    _ => (0, 0),
                };
            }
            if info.x_res == 0 && info.y_res != 0 {
                info.x_res = info.y_res;
            }
            if info.y_res == 0 && info.x_res != 0 {
                info.y_res = info.x_res;
            }
        }
        0xFFE1 => {
            let length = be16(4) - 2;
            if length > 5 && data.get(6..11) == Some(b"Exif\0") {
                let end = (6 + length as usize).min(data.len());
                (info.x_res, info.y_res) = exif_resolution(&data[11..end]);
            }
        }
        _ => {}
    }
    let mut pos = 0;
    loop {
        if pos >= data.len() {
            return fail("reading JPEG image failed (premature file end)");
        }
        if data[pos] != 0xFF {
            return fail("reading JPEG image failed (no marker found)");
        }
        let m = *data.get(pos + 1).unwrap_or(&0);
        pos += 2;
        match m {
            0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return fail("unsupported type of compression"),
            0xC0..=0xC3 => {
                info.color_depth = *data.get(pos + 2).unwrap_or(&0) as i32;
                info.height = be16(pos + 3);
                info.width = be16(pos + 5);
                return match data.get(pos + 7).copied().unwrap_or(0) {
                    1 | 3 | 4 => Ok(()),
                    c => fail(format!("Unsupported color space {c}")),
                };
            }
            0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7 => {}
            _ => pos += be16(pos) as usize,
        }
    }
}

fn jbig2(data: &[u8], info: &mut ImageInfo) -> Result<(), ImageError> {
    let flags = *data.get(8).unwrap_or(&0);
    let mut pos = 9;
    if flags & 2 == 0 {
        pos += 4;
    }
    let be32 = |at: usize| data.get(at..at + 4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()));
    loop {
        if pos + 6 > data.len() {
            return fail("reading JBIG2 image failed (no page information)");
        }
        let seg_flags = data[pos + 4];
        let kind = seg_flags & 63;
        let refs = data[pos + 5];
        let mut p = pos + 6;
        let count = (refs >> 5) as usize;
        let ref_size = if count == 7 { return fail("reading JBIG2 image failed (long segment references)") } else { 1 };
        p += count * ref_size;
        p += if seg_flags & 64 != 0 { 4 } else { 1 };
        let len = be32(p) as usize;
        p += 4;
        if kind == 48 {
            info.width = be32(p) as i32;
            info.height = be32(p + 4) as i32;
            info.x_res = c_round(be32(p + 8) as f64 * 0.0254);
            info.y_res = c_round(be32(p + 12) as f64 * 0.0254);
            info.color_depth = 0;
            return Ok(());
        }
        pos = p + len;
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Obj {
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u8>),
    Name(Vec<u8>),
    Array(Vec<Obj>),
    Dict(HashMap<Vec<u8>, Obj>),
    Ref(u32, u16),
    Stream(HashMap<Vec<u8>, Obj>, usize, usize),
}

impl Obj {
    fn dict(&self) -> Option<&HashMap<Vec<u8>, Obj>> {
        match self {
            Obj::Dict(d) | Obj::Stream(d, ..) => Some(d),
            _ => None,
        }
    }

    fn num(&self) -> Option<f64> {
        match self {
            Obj::Num(n) => Some(*n),
            _ => None,
        }
    }
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0)
}

fn delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

impl<'a> Parser<'a> {
    fn skip(&mut self) {
        while let Some(&b) = self.data.get(self.pos) {
            if space(b) {
                self.pos += 1;
            } else if b == b'%' {
                while self.data.get(self.pos).is_some_and(|&b| b != b'\n' && b != b'\r') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let s = self.pos;
        while self.data.get(self.pos).is_some_and(|&b| !space(b) && !delim(b)) {
            self.pos += 1;
        }
        &self.data[s..self.pos]
    }

    fn object(&mut self, depth: usize) -> Option<Obj> {
        if depth > 64 {
            return None;
        }
        self.skip();
        let b = *self.data.get(self.pos)?;
        match b {
            b'/' => {
                self.pos += 1;
                Some(Obj::Name(self.word().to_vec()))
            }
            b'(' => {
                let mut level = 0;
                let s = self.pos;
                while let Some(&c) = self.data.get(self.pos) {
                    self.pos += 1;
                    match c {
                        b'\\' => self.pos += 1,
                        b'(' => level += 1,
                        b')' => {
                            level -= 1;
                            if level == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                Some(Obj::Str(self.data[s + 1..self.pos.saturating_sub(1).max(s + 1)].to_vec()))
            }
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                let mut d = HashMap::new();
                loop {
                    self.skip();
                    if self.data.get(self.pos..self.pos + 2) == Some(b">>") {
                        self.pos += 2;
                        break;
                    }
                    let Obj::Name(k) = self.object(depth + 1)? else { return None };
                    let v = self.object(depth + 1)?;
                    d.insert(k, v);
                }
                self.skip();
                if self.data[self.pos..].starts_with(b"stream") {
                    self.pos += 6;
                    if self.data.get(self.pos) == Some(&b'\r') {
                        self.pos += 1;
                    }
                    if self.data.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    return Some(Obj::Stream(d, self.pos, 0));
                }
                Some(Obj::Dict(d))
            }
            b'<' => {
                self.pos += 1;
                let s = self.pos;
                while self.data.get(self.pos).is_some_and(|&c| c != b'>') {
                    self.pos += 1;
                }
                let hex: Vec<u8> = self.data[s..self.pos].iter().copied().filter(|c| c.is_ascii_hexdigit()).collect();
                self.pos += 1;
                Some(Obj::Str(
                    hex.chunks(2)
                        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap_or("0"), 16).unwrap_or(0))
                        .collect(),
                ))
            }
            b'[' => {
                self.pos += 1;
                let mut v = Vec::new();
                loop {
                    self.skip();
                    if self.data.get(self.pos) == Some(&b']') {
                        self.pos += 1;
                        break;
                    }
                    v.push(self.object(depth + 1)?);
                }
                Some(Obj::Array(v))
            }
            _ => {
                let w = self.word();
                if w.is_empty() {
                    self.pos += 1;
                    return None;
                }
                match w {
                    b"true" => return Some(Obj::Bool(true)),
                    b"false" => return Some(Obj::Bool(false)),
                    b"null" => return Some(Obj::Null),
                    _ => {}
                }
                let n: f64 = std::str::from_utf8(w).ok()?.parse().ok()?;
                let save = self.pos;
                if w.iter().all(u8::is_ascii_digit) {
                    self.skip();
                    let g = self.word();
                    if !g.is_empty() && g.iter().all(u8::is_ascii_digit) {
                        self.skip();
                        if self.data.get(self.pos) == Some(&b'R') {
                            self.pos += 1;
                            let generation: u16 = std::str::from_utf8(g).ok()?.parse().ok()?;
                            return Some(Obj::Ref(n as u32, generation));
                        }
                    }
                    self.pos = save;
                }
                Some(Obj::Num(n))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Loc {
    Offset(usize),
    InStream(u32, u32),
}

struct PdfFile<'a> {
    data: &'a [u8],
    xref: HashMap<u32, Loc>,
    trailer: HashMap<Vec<u8>, Obj>,
    cache: std::cell::RefCell<HashMap<u32, Obj>>,
}

fn find_last(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).rposition(|w| w == needle)
}

impl<'a> PdfFile<'a> {
    fn open(data: &'a [u8]) -> Option<PdfFile<'a>> {
        let mut f = PdfFile { data, xref: HashMap::new(), trailer: HashMap::new(), cache: Default::default() };
        let tail = &data[data.len().saturating_sub(1100)..];
        let read_chain = (|| {
            let at = find_last(tail, b"startxref")? + data.len() - tail.len() + 9;
            let mut p = Parser { data, pos: at };
            let mut offset = p.object(0)?.num()? as usize;
            let mut seen = std::collections::HashSet::new();
            while seen.insert(offset) {
                let prev = f.read_section(offset)?;
                match prev {
                    Some(o) => offset = o,
                    None => break,
                }
            }
            Some(())
        })();
        if read_chain.is_none() || !f.trailer.contains_key(b"Root".as_slice()) {
            f.reconstruct();
        }
        Some(f)
    }

    fn read_section(&mut self, offset: usize) -> Option<Option<usize>> {
        let mut p = Parser { data: self.data, pos: offset };
        p.skip();
        if self.data[p.pos..].starts_with(b"xref") {
            p.pos += 4;
            loop {
                p.skip();
                if self.data[p.pos..].starts_with(b"trailer") {
                    p.pos += 7;
                    break;
                }
                let start = p.object(0)?.num()? as u32;
                let count = p.object(0)?.num()? as u32;
                for i in 0..count {
                    p.skip();
                    let off = std::str::from_utf8(p.word()).ok()?.parse::<usize>().ok()?;
                    p.skip();
                    p.word();
                    p.skip();
                    let kind = p.word();
                    if kind == b"n" {
                        self.xref.entry(start + i).or_insert(Loc::Offset(off));
                    }
                }
            }
            let Obj::Dict(t) = p.object(0)? else { return None };
            let prev = t.get(b"Prev".as_slice()).and_then(Obj::num).map(|v| v as usize);
            if let Some(x) = t.get(b"XRefStm".as_slice()).and_then(Obj::num) {
                self.read_section(x as usize);
            }
            for (k, v) in &t {
                self.trailer.entry(k.clone()).or_insert_with(|| v.clone());
            }
            return Some(prev);
        }
        p.object(0)?;
        p.object(0)?;
        p.skip();
        p.word();
        let stream = p.object(0)?;
        let Obj::Stream(d, ..) = &stream else { return None };
        let bytes = self.stream_data(&stream, &d.clone())?;
        let w: Vec<usize> = match d.get(b"W".as_slice())? {
            Obj::Array(a) => a.iter().filter_map(Obj::num).map(|v| v as usize).collect(),
            _ => return None,
        };
        let size = d.get(b"Size".as_slice()).and_then(Obj::num).unwrap_or(0.0) as u32;
        let index: Vec<u32> = match d.get(b"Index".as_slice()) {
            Some(Obj::Array(a)) => a.iter().filter_map(Obj::num).map(|v| v as u32).collect(),
            _ => vec![0, size],
        };
        let row = w.iter().sum::<usize>();
        let field = |r: &[u8], i: usize| -> u64 {
            let s: usize = w[..i].iter().sum();
            r[s..s + w[i]].iter().fold(0u64, |a, &b| (a << 8) | b as u64)
        };
        let mut rows = bytes.chunks_exact(row.max(1));
        for pair in index.chunks(2) {
            for n in pair[0]..pair[0] + pair.get(1).copied().unwrap_or(0) {
                let Some(r) = rows.next() else { break };
                let kind = if w[0] == 0 { 1 } else { field(r, 0) };
                match kind {
                    1 => {
                        self.xref.entry(n).or_insert(Loc::Offset(field(r, 1) as usize));
                    }
                    2 => {
                        self.xref.entry(n).or_insert(Loc::InStream(field(r, 1) as u32, field(r, 2) as u32));
                    }
                    _ => {}
                }
            }
        }
        let prev = d.get(b"Prev".as_slice()).and_then(Obj::num).map(|v| v as usize);
        for (k, v) in d {
            self.trailer.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Some(prev)
    }

    fn reconstruct(&mut self) {
        let data = self.data;
        let mut i = 0;
        while let Some(at) = data[i..].windows(4).position(|w| w == b" obj").map(|p| p + i) {
            let mut s = at;
            while s > 0 && (data[s - 1].is_ascii_digit() || data[s - 1] == b' ') {
                s -= 1;
            }
            let mut p = Parser { data, pos: s };
            if let (Some(Obj::Num(n)), Some(Obj::Num(_))) = (p.object(0), p.object(0)) {
                self.xref.insert(n as u32, Loc::Offset(s));
                let mut q = Parser { data, pos: at + 4 };
                if let Some(Obj::Stream(d, ..)) = q.object(0)
                    && d.get(b"Type".as_slice()) == Some(&Obj::Name(b"XRef".to_vec()))
                {
                    for (k, v) in d {
                        self.trailer.entry(k).or_insert(v);
                    }
                }
            }
            i = at + 4;
        }
        if let Some(t) = find_last(data, b"trailer") {
            let mut p = Parser { data, pos: t + 7 };
            if let Some(Obj::Dict(d)) = p.object(0) {
                for (k, v) in d {
                    self.trailer.insert(k, v);
                }
            }
        }
    }

    fn stream_data(&self, stream: &Obj, dict: &HashMap<Vec<u8>, Obj>) -> Option<Vec<u8>> {
        let Obj::Stream(_, start, _) = stream else { return None };
        let len = match dict.get(b"Length".as_slice()) {
            Some(Obj::Num(n)) => *n as usize,
            Some(r @ Obj::Ref(..)) => self.resolve(r).num()? as usize,
            _ => self.data[*start..].windows(9).position(|w| w == b"endstream")?,
        };
        let raw = self.data.get(*start..(*start + len).min(self.data.len()))?;
        let filters = match dict.get(b"Filter".as_slice()) {
            Some(Obj::Name(n)) => vec![n.clone()],
            Some(Obj::Array(a)) => {
                a.iter().filter_map(|o| if let Obj::Name(n) = o { Some(n.clone()) } else { None }).collect()
            }
            _ => Vec::new(),
        };
        let mut out = raw.to_vec();
        for f in filters {
            if f != b"FlateDecode" {
                return None;
            }
            let mut d = flate2::read::ZlibDecoder::new(&out[..]);
            let mut v = Vec::new();
            std::io::Read::read_to_end(&mut d, &mut v).ok();
            out = v;
        }
        if let Some(Obj::Dict(p)) = dict.get(b"DecodeParms".as_slice()) {
            let predictor = p.get(b"Predictor".as_slice()).and_then(Obj::num).unwrap_or(1.0) as u32;
            if predictor >= 10 {
                let columns = p.get(b"Columns".as_slice()).and_then(Obj::num).unwrap_or(1.0) as usize;
                out = png_unpredict(&out, columns);
            }
        }
        Some(out)
    }

    fn load(&self, n: u32) -> Obj {
        if let Some(o) = self.cache.borrow().get(&n) {
            return o.clone();
        }
        let obj = match self.xref.get(&n) {
            Some(Loc::Offset(off)) => {
                let mut p = Parser { data: self.data, pos: *off };
                p.object(0);
                p.object(0);
                p.skip();
                p.word();
                p.object(0).unwrap_or(Obj::Null)
            }
            Some(Loc::InStream(s, i)) => self.from_object_stream(*s, *i).unwrap_or(Obj::Null),
            None => Obj::Null,
        };
        self.cache.borrow_mut().insert(n, obj.clone());
        obj
    }

    fn from_object_stream(&self, s: u32, i: u32) -> Option<Obj> {
        let stream = self.load(s);
        let d = stream.dict()?.clone();
        let data = self.stream_data(&stream, &d)?;
        let count = d.get(b"N".as_slice()).and_then(Obj::num)? as u32;
        let first = d.get(b"First".as_slice()).and_then(Obj::num)? as usize;
        let mut p = Parser { data: &data, pos: 0 };
        let mut offsets = Vec::new();
        for _ in 0..count {
            p.object(0)?;
            offsets.push(p.object(0)?.num()? as usize);
        }
        let mut q = Parser { data: &data, pos: first + *offsets.get(i as usize)? };
        q.object(0)
    }

    fn resolve(&self, o: &Obj) -> Obj {
        let mut cur = o.clone();
        for _ in 0..32 {
            match cur {
                Obj::Ref(n, _) => cur = self.load(n),
                other => return other,
            }
        }
        Obj::Null
    }

    fn get(&self, d: &HashMap<Vec<u8>, Obj>, key: &[u8]) -> Obj {
        d.get(key).map_or(Obj::Null, |o| self.resolve(o))
    }
}

fn png_unpredict(data: &[u8], columns: usize) -> Vec<u8> {
    let row = columns + 1;
    let mut out = Vec::with_capacity(data.len());
    let mut prev = vec![0u8; columns];
    for r in data.chunks(row) {
        let (filter, bytes) = (r[0], &r[1..]);
        let mut cur = vec![0u8; columns];
        for i in 0..bytes.len().min(columns) {
            let left = if i > 0 { cur[i - 1] } else { 0 };
            let up = prev[i];
            let ul = if i > 0 { prev[i - 1] } else { 0 };
            cur[i] = match filter {
                1 => bytes[i].wrapping_add(left),
                2 => bytes[i].wrapping_add(up),
                3 => bytes[i].wrapping_add(((left as u16 + up as u16) / 2) as u8),
                4 => {
                    let p = left as i16 + up as i16 - ul as i16;
                    let (pa, pb, pc) = ((p - left as i16).abs(), (p - up as i16).abs(), (p - ul as i16).abs());
                    let pred = if pa <= pb && pa <= pc {
                        left
                    } else if pb <= pc {
                        up
                    } else {
                        ul
                    };
                    bytes[i].wrapping_add(pred)
                }
                _ => bytes[i],
            };
        }
        out.extend_from_slice(&cur);
        prev = cur;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

impl Rect {
    fn from(o: &Obj, f: &PdfFile) -> Option<Rect> {
        let Obj::Array(a) = o else { return None };
        let v: Vec<f64> = a.iter().filter_map(|x| f.resolve(x).num()).collect();
        if v.len() < 4 {
            return None;
        }
        Some(Rect { x1: v[0].min(v[2]), y1: v[1].min(v[3]), x2: v[0].max(v[2]), y2: v[1].max(v[3]) })
    }

    fn clip_to(&mut self, b: &Rect) {
        self.x1 = self.x1.clamp(b.x1, b.x2);
        self.x2 = self.x2.clamp(b.x1, b.x2);
        self.y1 = self.y1.clamp(b.y1, b.y2);
        self.y2 = self.y2.clamp(b.y1, b.y2);
    }
}

struct PageAttrs {
    media: Rect,
    crop: Option<Rect>,
    rotate: i32,
    resources: Obj,
}

fn collect_pages(f: &PdfFile, node: &Obj, inherited: &PageAttrs, out: &mut Vec<(Obj, PageAttrs)>, depth: usize) {
    if depth > 64 {
        return;
    }
    let Some(d) = node.dict() else { return };
    let mut attrs = PageAttrs {
        media: inherited.media,
        crop: inherited.crop,
        rotate: inherited.rotate,
        resources: inherited.resources.clone(),
    };
    if let r @ Obj::Dict(_) = f.get(d, b"Resources") {
        attrs.resources = r;
    }
    if let Some(r) = Rect::from(&f.get(d, b"MediaBox"), f) {
        attrs.media = r;
    }
    if let Some(r) = Rect::from(&f.get(d, b"CropBox"), f) {
        attrs.crop = Some(r);
    }
    if let Some(r) = f.get(d, b"Rotate").num() {
        attrs.rotate = r as i32;
    }
    match f.get(d, b"Kids") {
        Obj::Array(kids) => {
            for k in &kids {
                let kid = f.resolve(k);
                let nested = PageAttrs {
                    media: attrs.media,
                    crop: attrs.crop,
                    rotate: attrs.rotate,
                    resources: attrs.resources.clone(),
                };
                collect_pages(f, &kid, &nested, out, depth + 1);
            }
        }
        _ => out.push((node.clone(), attrs)),
    }
}

fn named_page(
    f: &PdfFile,
    catalog: &HashMap<Vec<u8>, Obj>,
    name: &[u8],
    pages: &[(Obj, PageAttrs)],
    refs: &[Option<u32>],
) -> Option<usize> {
    fn search(f: &PdfFile, node: &Obj, name: &[u8], depth: usize) -> Option<Obj> {
        let d = node.dict()?;
        if depth > 32 {
            return None;
        }
        if let Obj::Array(names) = f.get(d, b"Names") {
            for pair in names.chunks(2) {
                if f.resolve(&pair[0]) == Obj::Str(name.to_vec()) {
                    return pair.get(1).map(|o| f.resolve(o));
                }
            }
        }
        if let Obj::Array(kids) = f.get(d, b"Kids") {
            for k in &kids {
                if let Some(o) = search(f, &f.resolve(k), name, depth + 1) {
                    return Some(o);
                }
            }
        }
        None
    }
    let mut dest = None;
    if let Some(names) = f.get(catalog, b"Names").dict() {
        dest = search(f, &f.get(names, b"Dests"), name, 0);
    }
    if dest.is_none()
        && let Some(dests) = f.get(catalog, b"Dests").dict()
    {
        dest = dests.get(name).map(|o| f.resolve(o));
    }
    let dest = match dest? {
        Obj::Dict(d) => f.get(&d, b"D"),
        o => o,
    };
    let Obj::Array(a) = dest else { return None };
    let Obj::Ref(n, _) = a.first()? else { return None };
    let _ = pages;
    refs.iter().position(|r| *r == Some(*n))
}

fn pdf_page(data: &[u8], mut info: ImageInfo, req: &PdfRequest) -> Result<ImageInfo, ImageError> {
    let Some(f) = PdfFile::open(data) else { return fail("xpdf: reading PDF image failed") };
    let version =
        data.get(5..8).and_then(|v| std::str::from_utf8(v).ok()).and_then(|v| v.parse::<f64>().ok()).unwrap_or(1.0);
    let Some(catalog) = f.trailer.get(b"Root".as_slice()).map(|r| f.resolve(r)).and_then(|c| c.dict().cloned()) else {
        return fail("xpdf: reading PDF image failed");
    };
    let default = PageAttrs {
        media: Rect { x1: 0.0, y1: 0.0, x2: 612.0, y2: 792.0 },
        crop: None,
        rotate: 0,
        resources: Obj::Null,
    };
    let mut pages = Vec::new();
    let root = f.get(&catalog, b"Pages");
    collect_pages(&f, &root, &default, &mut pages, 0);
    let refs = page_refs(&f, catalog.get(b"Pages".as_slice()), 0);
    info.pages = pages.len() as i32;
    let page = match req.named {
        Some(name) => match named_page(&f, &catalog, name.as_bytes(), &pages, &refs) {
            Some(i) => i as i32 + 1,
            None => return fail(format!("PDF inclusion: invalid destination <{name}>")),
        },
        None => {
            if req.page <= 0 || req.page > info.pages {
                return fail(format!("PDF inclusion: required page does not exist <{}>", info.pages));
            }
            req.page
        }
    };
    info.page = page;
    let (node, attrs) = &pages[page as usize - 1];
    let d = node.dict().cloned().unwrap_or_default();
    let mut crop = match attrs.crop {
        None => attrs.media,
        Some(mut c) => {
            if c.x2 - c.x1 > attrs.media.x2 - attrs.media.x1 {
                c.x1 = attrs.media.x1;
                c.x2 = attrs.media.x2;
            }
            if c.y2 - c.y1 > attrs.media.y2 - attrs.media.y1 {
                c.y1 = attrs.media.y1;
                c.y2 = attrs.media.y2;
            }
            c
        }
    };
    let other = |key: &[u8]| Rect::from(&f.get(&d, key), &f).unwrap_or(crop);
    let (mut bleed, mut trim, mut art) = (other(b"BleedBox"), other(b"TrimBox"), other(b"ArtBox"));
    for r in [&mut crop, &mut bleed, &mut trim, &mut art] {
        r.clip_to(&attrs.media);
    }
    let b = match req.pagebox {
        BOX_MEDIA => attrs.media,
        BOX_CROP => crop,
        BOX_BLEED => bleed,
        BOX_TRIM => trim,
        BOX_ART => art,
        n => return fail(format!("PDF inclusion: unknown value of pagebox spec ({n})")),
    };
    info.orig_x = bp2int(b.x1);
    info.width = bp2int(b.x2 - b.x1);
    info.orig_y = bp2int(b.y1);
    info.height = bp2int(b.y2 - b.y1);
    info.rotate = attrs.rotate.rem_euclid(360);
    info.has_group = !matches!(f.get(&d, b"Group"), Obj::Null);
    info.fonts = replaceable_fonts(&f, &attrs.resources);
    let wanted = req.version_wanted.0 as f64 + req.version_wanted.1 as f64 * 0.1;
    let found = (version * 10.0).round() / 10.0;
    if found > wanted + 0.01 {
        let msg = format!("PDF inclusion: found PDF version <{found:.1}>, but at most version <{wanted:.1}> allowed");
        if req.errorlevel > 0 {
            return fail(msg);
        } else if req.errorlevel == 0 {
            return Err(ImageError::Warn(msg, Box::new(info)));
        }
    }
    Ok(info)
}

fn replaceable_fonts(f: &PdfFile, resources: &Obj) -> Vec<String> {
    let mut out = Vec::new();
    let Some(r) = resources.dict() else { return out };
    let fonts = f.get(r, b"Font");
    let Some(fonts) = fonts.dict() else { return out };
    let mut keys: Vec<&Vec<u8>> = fonts.keys().collect();
    keys.sort();
    for key in keys {
        if !matches!(fonts[key], Obj::Ref(..)) {
            continue;
        }
        let font = f.resolve(&fonts[key]);
        let Some(fd) = font.dict() else { continue };
        if f.get(fd, b"Subtype") != Obj::Name(b"Type1".to_vec()) {
            continue;
        }
        let Obj::Name(base) = f.get(fd, b"BaseFont") else { continue };
        if !matches!(fd.get(b"FontDescriptor".as_slice()), Some(Obj::Ref(..))) {
            continue;
        }
        let desc = f.get(fd, b"FontDescriptor");
        let Some(desc) = desc.dict() else { continue };
        let type1 = matches!(f.get(desc, b"FontFile"), Obj::Stream(..));
        let type1c = match f.get(desc, b"FontFile3") {
            Obj::Stream(d, ..) => f.get(&d, b"Subtype") == Obj::Name(b"Type1C".to_vec()),
            _ => false,
        };
        if type1 || type1c {
            out.push(String::from_utf8_lossy(&base).into_owned());
        }
    }
    out
}

fn page_refs(f: &PdfFile, node: Option<&Obj>, depth: usize) -> Vec<Option<u32>> {
    let Some(node) = node else { return Vec::new() };
    if depth > 64 {
        return Vec::new();
    }
    let own = if let Obj::Ref(n, _) = node { Some(*n) } else { None };
    let resolved = f.resolve(node);
    let Some(d) = resolved.dict() else { return Vec::new() };
    match d.get(b"Kids".as_slice()).map(|k| f.resolve(k)) {
        Some(Obj::Array(kids)) => kids.iter().flat_map(|k| page_refs(f, Some(k), depth + 1)).collect(),
        _ => vec![own],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> PdfRequest<'static> {
        PdfRequest { page: 1, named: None, pagebox: BOX_CROP, version_wanted: (1, 7), errorlevel: 0 }
    }

    #[test]
    fn png_size_and_resolution() {
        let mut d = b"\x89PNG\r\n\x1A\n".to_vec();
        d.extend_from_slice(&13u32.to_be_bytes());
        d.extend_from_slice(b"IHDR");
        d.extend_from_slice(&[0, 0, 0, 20, 0, 0, 0, 10, 8, 2, 0, 0, 0]);
        d.extend_from_slice(&[0; 4]);
        d.extend_from_slice(&9u32.to_be_bytes());
        d.extend_from_slice(b"pHYs");
        d.extend_from_slice(&11811u32.to_be_bytes());
        d.extend_from_slice(&11811u32.to_be_bytes());
        d.push(1);
        let i = read(&d, "a.png", "a.png", &req()).unwrap();
        assert_eq!((i.width, i.height, i.x_res, i.y_res, i.color_depth), (20, 10, 300, 300, 8));
    }

    #[test]
    fn pdf_page_boxes() {
        let body = b"%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 100] >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /CropBox [10 10 110 60] /Rotate 90 >> endobj\ntrailer << /Root 1 0 R >>\n";
        let i = read(body, "a.pdf", "a.pdf", &req()).unwrap();
        assert_eq!(i.width, bp2int(100.0));
        assert_eq!(i.height, bp2int(50.0));
        assert_eq!(i.orig_x, bp2int(10.0));
        assert_eq!(i.rotate, 90);
        assert_eq!(i.pages, 1);
    }
}
