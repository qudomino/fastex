use crate::font::{CharInfo, Font};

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

    fn lig_kern_start(&self, _c: u32) -> Option<usize> {
        None
    }

    fn lig_kern_step(&self, k: usize) -> LigKernStep {
        panic!("font {} has no ligature/kern program, so instruction {k} cannot be read", self.name)
    }

    fn lig_kern_kern(&self, _step: LigKernStep) -> i32 {
        0
    }

    fn bchar_label(&self) -> Option<usize> {
        None
    }

    fn bchar(&self) -> u32 {
        NON_CHAR
    }

    fn false_bchar(&self) -> u32 {
        NON_CHAR
    }
}
