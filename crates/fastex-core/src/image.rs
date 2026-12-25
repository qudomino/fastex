//! What `\pdfximage` learns from an image file: its type, pixel size and resolution,
//! or for a PDF its page box, rotation and page count, read as pdfTeX's `readimage`
//! (with libpng, its JPEG reader and xpdf) reads them.

use fastex_display::graphics::ImageFormat;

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
    /// For PDF pages: the distances of the box from the left and top edges of the media
    /// box, as the page is seen once it is rotated.
    pub left: i32,
    pub top: i32,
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
    /// For PDF pages: what pdfTeX reports while it copies the page.
    pub pdf_write: Vec<PdfWrite>,
}

/// A message or font replacement of pdfTeX's `write_epdf`, in the order it happens.
#[derive(Clone, Debug, PartialEq)]
pub enum PdfWrite {
    Print(String),
    Warn(String),
    Fail(String),
    /// The page has a `/Group`; pdfTeX warns when no page group object is pending
    /// and fails when the entry is not a dictionary.
    PageGroup {
        is_dict: bool,
    },
    /// An embedded Type 1 font with this base name, replaced when the map knows it.
    ReplaceFont(String),
}

#[derive(Debug)]
pub enum ImageError {
    Fail(String),
    Warn(String, Box<ImageInfo>),
    WarnThenFail(String, String),
}

fn fail<T>(m: impl Into<String>) -> Result<T, ImageError> {
    Err(ImageError::Fail(m.into()))
}

fn c_round(x: f64) -> i32 {
    x.round() as i32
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
        left: 0,
        top: 0,
        has_group: false,
        has_alpha: false,
        palette: false,
        png_copyable: false,
        png_gamma_chunk: false,
        png_trns: false,
        pdf_write: Vec::new(),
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
        ImageFormat::Pdf => return crate::pdfimage::read(data, info, pdf),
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
        assert_eq!(i.width, crate::pdfimage::bp2int(100.0));
        assert_eq!(i.height, crate::pdfimage::bp2int(50.0));
        assert_eq!(i.orig_x, crate::pdfimage::bp2int(10.0));
        assert_eq!(i.rotate, 90);
        assert_eq!([i.left, i.top], [10.0; 2].map(crate::pdfimage::bp2int));
        assert_eq!(i.pages, 1);
    }
}
