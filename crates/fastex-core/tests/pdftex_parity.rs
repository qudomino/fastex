use fastex_core::engine::{Engine, Interaction};
use fastex_core::input::FileSystem;
use fastex_kpse::{Format, Kpse};
use std::path::{Path, PathBuf};

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/core")
}

/// Files the cases read. Each case gets copies beside it, because TeX prints the path of
/// every file it opens and breaks lines by its length.
const LIBRARY: [&str; 2] = ["plain.tex", "hyphen.tex"];

fn from_file_line(text: &[u8], name: &str) -> String {
    let text = String::from_utf8_lossy(text);
    let marker = format!("(./{name}.tex");
    let start = text.find(&marker).unwrap_or_else(|| panic!("the transcript of {name} never opens {marker}"));
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    text[line_start..].to_string()
}

fn run_ini(name: &str) -> (String, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("pdftex-parity").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(corpus_dir().join(format!("{name}.tex")), dir.join(format!("{name}.tex"))).unwrap();
    let kpse = Kpse::new("pdftex");
    for file in LIBRARY {
        let found = kpse.find(file, Format::Tex).unwrap_or_else(|| panic!("TeX Live has no {file}"));
        std::fs::copy(found, dir.join(file)).unwrap();
    }
    let mut engine = Engine::new(FileSystem::new(&dir));
    engine.interaction = Interaction::Nonstop;
    let _ = engine.run(&format!("{name}.tex"));
    (from_file_line(&engine.out.term, name), from_file_line(&engine.out.log, name))
}

fn check(name: &str) {
    let expected = |ext: &str| {
        std::fs::read_to_string(corpus_dir().join("expected").join(format!("{name}.{ext}")))
            .unwrap_or_else(|e| panic!("missing recorded pdfTeX output for {name}.{ext}: {e}"))
    };
    let (term, log) = run_ini(name);
    assert_eq!(term, expected("term"), "terminal output of {name} differs from pdfTeX");
    assert_eq!(log, expected("log"), "log of {name} differs from pdfTeX");
}

#[test]
fn boxes_glue_kerns_and_rules() {
    check("boxes1");
}

#[test]
fn lists_leaders_unboxing_and_baselines() {
    check("lists1");
}

#[test]
fn paragraphs_and_box_diagnostics() {
    check("par1");
}

#[test]
fn errors_groups_and_tracing() {
    check("err1");
}

#[test]
fn display_limits_registers_space_factor_and_node_types() {
    check("misc1");
}

#[test]
fn ligatures_kerns_accents_and_spaces_in_computer_modern() {
    check("font1");
}

#[test]
fn boundary_character_kerns_and_language_whatsits_in_ec_fonts() {
    check("font2");
}

#[test]
fn accents_italic_corrections_and_font_dimen_spaces() {
    check("font3");
}

#[test]
fn line_breaking_passes_looseness_shapes_and_tracing() {
    check("break1");
}

#[test]
fn last_line_fit_penalty_arrays_line_dimens_migration_and_shrinkage() {
    check("break2");
}

#[test]
fn texxet_lr_nodes_across_line_breaks() {
    check("texxet1");
}

#[test]
fn showhyphens_with_plain_patterns_and_uchyph() {
    check("hyph1");
}

#[test]
fn ligature_reconstitution_around_hyphens_and_hyphen_chars() {
    check("hyph2");
}

#[test]
fn patterns_are_too_late_after_the_first_hyphenation_pass() {
    check("hyph3");
}

#[test]
fn plain_tex_paragraphs_and_show_lists() {
    check("plain1");
}

#[test]
fn generated_paragraphs_across_fonts_widths_and_tolerances() {
    check("stress1");
}

#[test]
fn math_scripts_fractions_radicals_and_left_right_in_boxes() {
    check("math1");
}

#[test]
fn math_generalized_fractions_styles_limits_accents_choices_spacing_and_penalties() {
    check("math2");
}

#[test]
fn displays_in_paragraphs_with_equation_numbers_shapes_and_pre_display_sizes() {
    check("math3");
}

#[test]
fn math_mode_error_recovery() {
    check("math4");
}

#[test]
fn texxet_displays_after_right_to_left_text() {
    check("math5");
}

#[test]
fn extensible_delimiters_big_operators_skewed_accents_and_math_symbols() {
    check("math6");
}

#[test]
fn show_lists_in_math_nonscript_mu_glue_penalties_and_display_parameters() {
    check("math7");
}

#[test]
fn plain_tables_tabbing_spans_and_alignments_in_paragraphs() {
    check("align1");
}

#[test]
fn halign_and_valign_spanning_glue_setting_adjustments_and_texxet() {
    check("align2");
}

#[test]
fn alignment_errors_groups_and_preamble_tracing() {
    check("align3");
}

#[test]
fn display_alignments_with_plain_math_macros() {
    check("align4");
}
