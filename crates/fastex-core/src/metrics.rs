use crate::engine::Engine;
use crate::font::{CharInfo, Font};
use crate::tfm::LigKern;
use crate::state::Glue;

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
    fn lig_kern_start(&self, c: u32) -> Option<usize>;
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

    fn lig_kern_start(&self, c: u32) -> Option<usize> {
        self.char_info(c).and_then(|i| Font::lig_kern_start(self, i))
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

    pub fn font_space_glue(&mut self, f: u32) -> Glue {
        if let Some(g) = self.fonts[f as usize].glue {
            return g;
        }
        let g = Glue {
            width: self.font_dimen_param(f, crate::codes::SPACE_CODE),
            stretch: self.font_dimen_param(f, crate::codes::SPACE_STRETCH_CODE),
            shrink: self.font_dimen_param(f, crate::codes::SPACE_SHRINK_CODE),
            stretch_order: 0,
            shrink_order: 0,
        };
        self.fonts[f as usize].glue = Some(g);
        g
    }
}
