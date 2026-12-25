use fastex_display::{GlyphSource, PathCommand};
use fastex_font::FontStore;
use fastex_font::charstring::CharstringError;
use fastex_font::kpse::{self, Format};
use fastex_font::type1::Type1Font;
use std::path::{Path, PathBuf};

fn load(name: &str) -> Type1Font {
    let path = kpse::pdftex().find(name, Format::Type1).unwrap_or_else(|| panic!("{name} not found by kpathsea"));
    Type1Font::parse(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn every_glyph_of_common_fonts_interprets() {
    for file in [
        "cmr10.pfb",
        "cmmi10.pfb",
        "cmsy10.pfb",
        "cmex10.pfb",
        "msam10.pfb",
        "msbm10.pfb",
        "eufm10.pfb",
        "lmr10.pfb",
        "lmri10.pfb",
        "utmr8a.pfb",
        "utmri8a.pfb",
        "usyr.pfb",
        "sfrm1000.pfb",
        "rtxr.pfb",
    ] {
        let font = load(file);
        assert!(font.glyph_count() > 20, "{file} has only {} glyphs", font.glyph_count());
        for glyph in 0..font.glyph_count() as u32 {
            if let Err(error) = font.outline(glyph) {
                panic!("{file} glyph {}: {error}", font.glyph_names[glyph as usize]);
            }
        }
    }
}

fn fonts_in(directory: &Path, fonts: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            fonts_in(&path, fonts);
        } else if path.extension().is_some_and(|e| e == "pfb") {
            fonts.push(path);
        }
    }
}

/// Reads a font with all its glyphs. Those that are put together in a way that Type 1 does
/// not allow are only printed.
fn read_all_glyphs(path: &Path) {
    let name = path.display();
    let font = Type1Font::parse(&std::fs::read(path).unwrap()).unwrap_or_else(|error| panic!("{name}: {error}"));
    for glyph in 0..font.glyph_count() as u32 {
        let glyph_name = &font.glyph_names[glyph as usize];
        match font.outline(glyph) {
            Ok(_) => {}
            Err(error @ (CharstringError::NestedSeac | CharstringError::SeacComponentMissing(_))) => {
                println!("{name}: glyph {glyph_name}: {error}");
            }
            Err(error) => panic!("{name}: glyph {glyph_name}: {error}"),
        }
    }
}

#[test]
fn every_type_1_font_of_tex_live_can_be_read() {
    let path = kpse::pdftex().find("cmr10.pfb", Format::Type1).unwrap();
    let root = path.ancestors().find(|d| d.ends_with("type1")).expect("fonts lie below a directory called type1");
    let mut fonts = Vec::new();
    fonts_in(root, &mut fonts);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        for part in fonts.chunks(fonts.len().div_ceil(threads)) {
            scope.spawn(|| part.iter().for_each(|path| read_all_glyphs(path)));
        }
    });
}

fn bounds(commands: &[PathCommand]) -> (f32, f32, f32, f32) {
    let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut add = |x: f32, y: f32| {
        b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
    };
    for c in commands {
        match *c {
            PathCommand::MoveTo(x, y) | PathCommand::LineTo(x, y) => add(x, y),
            PathCommand::CurveTo(_, _, _, _, x, y) => add(x, y),
            PathCommand::Close => {}
        }
    }
    b
}

#[test]
fn cmr10_glyph_shapes_are_plausible() {
    let font = load("cmr10.pfb");
    let outline = |name: &str| font.outline(font.glyph_by_name(name).unwrap()).unwrap();
    let h = bounds(&outline("H").commands);
    assert!((h.0 - 33.0).abs() < 3.0 && (h.2 - 717.0).abs() < 5.0, "H x-extent {h:?}");
    assert!(h.1.abs() < 1.0 && (h.3 - 683.0).abs() < 2.0, "H y-extent {h:?}");
    let o = outline("o");
    assert_eq!(o.commands.iter().filter(|c| matches!(c, PathCommand::MoveTo(..))).count(), 2);
}

#[test]
fn seac_composes_base_and_accent() {
    let font = load("utmr8a.pfb");
    let eacute = font.outline(font.glyph_by_name("eacute").unwrap()).unwrap();
    let e = font.outline(font.glyph_by_name("e").unwrap()).unwrap();
    let contours =
        |o: &fastex_display::Outline| o.commands.iter().filter(|c| matches!(c, PathCommand::MoveTo(..))).count();
    assert!(contours(&eacute) > contours(&e), "eacute should contain e plus an accent");
    let (_, _, _, top) = bounds(&eacute.commands);
    let (_, _, _, e_top) = bounds(&e.commands);
    assert!(top > e_top + 100.0);
}

#[test]
fn store_resolves_reencoded_fonts() {
    let mut store = FontStore::new();
    let times = store.native("ptmr8r").expect("ptmr8r maps to utmr8a.pfb via 8r.enc");
    let face = store.face_info(times.face).unwrap();
    assert!(face.path.ends_with("utmr8a.pfb"));
    let a = times.glyphs[b'A' as usize].expect("A is encoded in 8r");
    assert_eq!(face.font.glyph_names[a.0 as usize], "A");
    let registered = times.glyphs[0xAE].expect("8r slot 0xAE is registered");
    assert_eq!(face.font.glyph_names[registered.0 as usize], "registered");
    let cmr = store.native("cmr10").unwrap();
    let ff = cmr.glyphs[0x0B].expect("OT1 slot 11 is ff in cmr10's builtin encoding");
    let cmr_face = store.face_info(cmr.face).unwrap();
    assert_eq!(cmr_face.font.glyph_names[ff.0 as usize], "ff");
    let id = store.instance(cmr.face, 10 * 65536);
    let instance = store.font(id).unwrap();
    assert!((instance.matrix[0] - 655.36).abs() < 1e-9 && (instance.matrix[3] + 655.36).abs() < 1e-9);
    assert!(store.outline(cmr.face, ff).is_some());
}

#[test]
fn store_applies_slant() {
    let mut store = FontStore::new();
    let slanted = store.native("ptmro8r").expect("ptmro8r is a slanted Times");
    let face = store.face_info(slanted.face).unwrap();
    assert!(face.matrix[2] > 0.0001, "slant should shear x by y: {:?}", face.matrix);
}

#[test]
fn glyph_names_of_tex_fonts_have_text() {
    use fastex_font::glyphlist::GlyphList;
    let list = GlyphList::tex_live();
    for (name, text) in [
        ("ff", "ff"),
        ("ffi", "ffi"),
        ("dotlessi", "ı"),
        ("dotlessj", "ȷ"),
        ("quotedblleft", "“"),
        ("endash", "–"),
        ("emdash", "—"),
        ("germandbls", "ß"),
        ("Gamma", "Γ"),
        ("Delta", "Δ"),
        ("Omega", "Ω"),
        ("minus", "−"),
        ("integraltext", "∫"),
    ] {
        assert_eq!(list.text(name).as_deref(), Some(text), "{name}");
    }
    let cmr10 = load("cmr10.pfb");
    let unnamed: Vec<&String> =
        cmr10.glyph_names.iter().filter(|n| *n != ".notdef" && list.text(n).is_none()).collect();
    assert!(unnamed.is_empty(), "cmr10 glyphs without text: {unnamed:?}");
}

#[test]
fn outlines_carry_the_declared_advance() {
    let cmr10 = load("cmr10.pfb");
    let a = cmr10.glyph_by_name("a").unwrap();
    assert_eq!(cmr10.outline(a).unwrap().advance, 500.0);
    let accented = load("lmr10.pfb");
    let eacute = accented.glyph_by_name("eacute").unwrap();
    let e = accented.glyph_by_name("e").unwrap();
    assert_eq!(accented.outline(eacute).unwrap().advance, accented.outline(e).unwrap().advance);
}
