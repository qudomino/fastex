use std::path::{Path, PathBuf};
use std::process::Command;

use fastex_display::{Color, GlyphSource, ItemKind, Page, SP_PER_INCH};
use fastex_dvi::Converter;
use fastex_font::FontStore;

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

fn run_tex(program: &str, source_text: &str, dir: &Path) -> Vec<u8> {
    let source = dir.join("doc.tex");
    std::fs::write(&source, source_text).unwrap();
    let mut command = Command::new(program);
    if program != "tex" {
        command.arg("-output-format=dvi");
    }
    let output = command
        .current_dir(dir)
        .args(["-interaction=nonstopmode", "doc.tex"])
        .output()
        .unwrap_or_else(|e| panic!("cannot run {program}: {e}"));
    std::fs::read(dir.join("doc.dvi")).unwrap_or_else(|_| {
        panic!(
            "{program} produced no DVI:\n{}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn origin() -> i32 {
    SP_PER_INCH.round() as i32
}

fn glyph_names(page: &Page, store: &FontStore) -> Vec<String> {
    page.items
        .iter()
        .filter_map(|item| match item.kind {
            ItemKind::Glyph { font, glyph, .. } => {
                let face = store.font(font)?.face;
                Some(store.face_info(face)?.font.glyph_names[glyph.0 as usize].clone())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn simple_plain_page_positions_glyphs_and_rules() {
    let dir = tempfile::tempdir().unwrap();
    let dvi = run_tex(
        "tex",
        r"\nopagenumbers\parindent=0pt AB\vrule width 10pt height 5pt depth 2pt\special{color push rgb 1 0 0}C\special{color pop}\bye",
        dir.path(),
    );
    let mut store = FontStore::new();
    let conversion = Converter::new().convert(&dvi, &mut store).unwrap();
    assert_eq!(conversion.document.pages.len(), 1);
    let page = &conversion.document.pages[0];
    let tfm = store.tfm("cmr10").unwrap();
    let ten_pt = 10 * 65536;
    let width = |c: u8| tfm.scaled_width(c as u32, ten_pt).unwrap();
    let kinds: Vec<_> = page.items.iter().map(|i| i.kind).collect();
    let [
        ItemKind::Glyph { x: xa, y: ya, .. },
        ItemKind::Glyph { x: xb, .. },
        ItemKind::Rule {
            x: xr,
            y: yr,
            width: wr,
            height: hr,
        },
        ItemKind::Glyph { x: xc, .. },
    ] = kinds[..]
    else {
        panic!("unexpected items {kinds:?}");
    };
    assert_eq!(xa, origin());
    assert_eq!(xb, xa + width(b'A'));
    assert_eq!(xr, xb + width(b'B'));
    assert_eq!((wr, hr), (10 * 65536, 7 * 65536));
    assert_eq!(
        yr + hr,
        ya + 2 * 65536,
        "rule bottom is depth below the baseline"
    );
    assert_eq!(xc, xr + wr);
    assert_eq!(glyph_names(page, &store), vec!["A", "B", "C"]);
    assert_eq!(page.color(page.items[3].color), Color::Rgb(1.0, 0.0, 0.0));
    assert_eq!(page.color(page.items[0].color), Color::BLACK);
    assert_eq!(conversion.stats.color_specials, 2);
}

struct DvitypeChar {
    code: u32,
    h: i32,
    v: i32,
}

fn dvitype_first_page(dvi_path: &Path) -> Vec<DvitypeChar> {
    let output = Command::new("dvitype")
        .arg("-output-level=4")
        .arg(dvi_path)
        .output()
        .expect("dvitype runs");
    let text = String::from_utf8_lossy(&output.stdout);
    let mut chars = Vec::new();
    let mut v = 0;
    let mut in_page = false;
    let after_last_eq = |s: &str| {
        s.rsplit('=')
            .next()
            .unwrap()
            .split([',', ')'])
            .next()
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap()
    };
    for line in text.lines() {
        if line.contains("beginning of page") {
            if in_page {
                break;
            }
            in_page = true;
            v = 0;
            continue;
        }
        if !in_page {
            continue;
        }
        if let Some(rest) = line.strip_prefix("level ") {
            let v_field = rest.split("v=").nth(1).unwrap();
            v = v_field.split(',').next().unwrap().parse().unwrap();
            continue;
        }
        let Some((_, op)) = line.split_once(": ") else {
            continue;
        };
        if let Some(i) = op.find("v:=") {
            v = after_last_eq(&op[i..op.find(", vv").unwrap_or(op.len())]);
        }
        let (code, rest) = if let Some(rest) = op.strip_prefix("setchar") {
            let (n, rest) = rest.split_once(' ').unwrap();
            (n.parse().unwrap(), rest)
        } else if let Some(rest) = op
            .strip_prefix("set1 ")
            .or_else(|| op.strip_prefix("put1 "))
        {
            let (n, rest) = rest.split_once(' ').unwrap();
            (n.parse().unwrap(), rest)
        } else {
            continue;
        };
        let h = rest
            .strip_prefix("h:=")
            .and_then(|r| r.split(['+', '-', ',']).next())
            .and_then(|n| n.parse().ok());
        if let Some(h) = h {
            chars.push(DvitypeChar { code, h, v });
        }
    }
    chars
}

#[test]
fn glyph_positions_match_dvitype_on_the_plain_corpus_page() {
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(corpus("plain.tex")).unwrap();
    let dvi = run_tex("tex", &text, dir.path());
    let expected = dvitype_first_page(&dir.path().join("doc.dvi"));
    assert!(
        expected.len() > 500,
        "dvitype listed only {} characters",
        expected.len()
    );
    let mut store = FontStore::new();
    let conversion = Converter::new().convert(&dvi, &mut store).unwrap();
    assert_eq!(conversion.document.pages.len(), 2);
    let glyphs: Vec<(i32, i32)> = conversion.document.pages[0]
        .items
        .iter()
        .filter_map(|i| match i.kind {
            ItemKind::Glyph { x, y, .. } => Some((x - origin(), y - origin())),
            _ => None,
        })
        .collect();
    assert_eq!(glyphs.len(), expected.len(), "one glyph per DVI character");
    for (index, (ours, theirs)) in glyphs.iter().zip(&expected).enumerate() {
        assert_eq!(
            *ours,
            (theirs.h, theirs.v),
            "character {index} (code {}) is misplaced",
            theirs.code
        );
    }
}

#[test]
fn virtual_fonts_resolve_to_base_glyphs() {
    let dir = tempfile::tempdir().unwrap();
    let dvi = run_tex(
        "pdflatex",
        "\\documentclass{article}\\usepackage[T1]{fontenc}\\usepackage{times}\\pagestyle{empty}\\begin{document}\\noindent fi\\'eA\\end{document}\n",
        dir.path(),
    );
    let mut store = FontStore::new();
    let conversion = Converter::new().convert(&dvi, &mut store).unwrap();
    let page = &conversion.document.pages[0];
    assert_eq!(glyph_names(page, &store), vec!["fi", "eacute", "A"]);
    let positions: Vec<i32> = page
        .items
        .iter()
        .filter_map(|i| match i.kind {
            ItemKind::Glyph { x, .. } => Some(x),
            _ => None,
        })
        .collect();
    let t1_times = store.tfm("ptmr8t").unwrap();
    let ten_pt = 10 * 65536;
    assert_eq!(
        positions[1] - positions[0],
        t1_times.scaled_width(0x1C, ten_pt).unwrap(),
        "fi advances by its ptmr8t width"
    );
    assert_eq!(
        positions[2] - positions[1],
        t1_times.scaled_width(0xE9, ten_pt).unwrap(),
        "é advances by its ptmr8t width"
    );
    let ItemKind::Glyph { font, .. } = page.items[0].kind else {
        unreachable!()
    };
    let instance = store.font(font).unwrap();
    assert_eq!(
        instance.size, ten_pt,
        "ptmr8t maps its local font ptmr8r at scale 1.0"
    );
    assert!(
        store
            .face_info(instance.face)
            .unwrap()
            .path
            .ends_with("utmr8a.pfb")
    );
}

#[test]
fn latex_papersize_special_sets_page_size() {
    let dir = tempfile::tempdir().unwrap();
    let dvi = run_tex(
        "pdflatex",
        "\\documentclass{article}\\usepackage{xcolor}\\begin{document}x\\end{document}\n",
        dir.path(),
    );
    let conversion = Converter::new()
        .convert(&dvi, &mut FontStore::new())
        .unwrap();
    let page = &conversion.document.pages[0];
    assert_eq!(page.width, (614.295f64 * 65536.0).round() as i32);
    assert_eq!(conversion.stats.ignored_specials.get("header"), Some(&1));
}
