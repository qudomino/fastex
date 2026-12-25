use crate::engine::Engine;
use crate::font::{CharInfo, CharTag, Font};
use crate::state::{FontCharCodeKind, Glue};
use crate::tfm::LigKern;

pub const NON_CHAR: u32 = 256;
pub const STOP_FLAG: u8 = 128;
pub const KERN_FLAG: u8 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LigKernStep {
    pub skip: u8,
    pub next: u8,
    pub op: u8,
    pub rem: u8,
}

pub trait TypesetMetrics {
    fn char_dimensions(&self, c: u32) -> Option<CharInfo>;
    fn lig_kern_step(&self, k: usize) -> LigKernStep;
    fn lig_kern_kern(&self, step: LigKernStep) -> i32;
    fn bchar_label(&self) -> Option<usize>;
    fn bchar(&self) -> u32;
    fn false_bchar(&self) -> u32;
}

impl TypesetMetrics for Font {
    fn char_dimensions(&self, c: u32) -> Option<CharInfo> {
        self.char_info(c).copied()
    }

    fn lig_kern_step(&self, k: usize) -> LigKernStep {
        let s = self.lig_kern[k];
        LigKernStep { skip: s.skip, next: s.next, op: s.op, rem: s.remainder }
    }

    fn lig_kern_kern(&self, step: LigKernStep) -> i32 {
        self.char_kern(&LigKern { skip: step.skip, next: step.next, op: step.op, remainder: step.rem })
    }

    fn bchar_label(&self) -> Option<usize> {
        self.bchar_label
    }

    fn bchar(&self) -> u32 {
        self.bchar
    }

    fn false_bchar(&self) -> u32 {
        self.false_bchar
    }
}

impl Engine {
    pub fn font_metrics(&self, f: u32) -> &Font {
        &self.fonts[f as usize]
    }

    pub fn font_char(&self, f: u32, c: u32) -> Option<CharInfo> {
        self.fonts[f as usize].char_dimensions(c)
    }

    /// What the character is tagged with now, as `\tagcode` and `\pdfnoligatures` remove
    /// the tag that the font was loaded with.
    pub fn char_tag(&self, f: u32, c: u32) -> CharTag {
        let font = &self.fonts[f as usize];
        match font.char_info(c).map_or(CharTag::None, |i| i.loaded_tag) {
            CharTag::None => CharTag::None,
            _ if self.st.eqtb.font_char_code(font.char_info_of, FontCharCodeKind::TagRemoved, c as u8) != 0 => {
                CharTag::None
            }
            tag => tag,
        }
    }

    /// Where the lig/kern program of the character starts, if it has one.
    pub fn lig_kern_start(&self, f: u32, c: u32) -> Option<usize> {
        if self.char_tag(f, c) != CharTag::Lig {
            return None;
        }
        let font = &self.fonts[f as usize];
        let k = font.char_info(c)?.remainder as usize;
        let first = font.lig_kern[k];
        Some(if first.skip > STOP_FLAG { first.restart_index() } else { k })
    }

    pub fn font_char_range(&self, f: u32) -> (u32, u32) {
        let font = &self.fonts[f as usize];
        (font.bc, font.ec)
    }

    pub fn font_hyphen_char(&self, f: u32) -> i32 {
        self.hyphen_char(f as usize)
    }

    pub fn font_file_name(&self, f: u32) -> String {
        self.fonts[f as usize].name.clone()
    }

    pub fn font_identifier_text(&self, f: u32) -> String {
        self.font_id_text(f as usize).to_string()
    }

    pub fn font_sizes(&self, f: u32) -> (i32, i32) {
        let font = &self.fonts[f as usize];
        (font.size, font.dsize)
    }

    pub fn font_dimen_param(&self, f: u32, n: u32) -> i32 {
        self.font_param(f as usize, n)
    }

    pub fn font_space_glue(&self, f: u32) -> Glue {
        Glue {
            width: self.font_dimen_param(f, crate::codes::SPACE_CODE),
            stretch: self.font_dimen_param(f, crate::codes::SPACE_STRETCH_CODE),
            shrink: self.font_dimen_param(f, crate::codes::SPACE_SHRINK_CODE),
            ..Glue::ZERO
        }
    }
}
