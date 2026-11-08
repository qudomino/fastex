use crate::engine::Engine;
use fastex_display::Page;
use fastex_dvi::Converter;
use fastex_dvi::convert::PageStream;
use fastex_font::FontStore;

pub struct DisplayOutput {
    pub converter: Converter,
    pub store: FontStore,
    stream: Option<PageStream>,
    pub pages: Vec<Page>,
    pub errors: Vec<String>,
}

fn preamble_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl Engine {
    pub fn enable_display(&mut self, store: FontStore) {
        self.display = Some(Box::new(DisplayOutput {
            converter: Converter::new(),
            store,
            stream: None,
            pages: Vec::new(),
            errors: Vec::new(),
        }));
    }

    pub fn shipped_pages(&self) -> &[Page] {
        self.display.as_deref().map_or(&[], |d| &d.pages)
    }

    pub fn display_warnings(&self) -> Vec<String> {
        let Some(d) = self.display.as_deref() else { return Vec::new() };
        let mut w = d.errors.clone();
        if let Some(s) = &d.stream {
            w.extend(s.warnings().iter().cloned());
        }
        w.extend(d.store.warnings.iter().cloned());
        w
    }

    pub(crate) fn display_page(&mut self, content: std::ops::Range<usize>) {
        let Some(d) = self.display.as_deref_mut() else { return };
        let bytes = &self.dvi.bytes;
        let converter = &mut d.converter;
        let stream = d.stream.get_or_insert_with(|| {
            converter.stream(preamble_u32(bytes, 2), preamble_u32(bytes, 6), preamble_u32(bytes, 10))
        });
        match converter.convert_page(stream, &mut d.store, &bytes[content]) {
            Ok(page) => d.pages.push(page),
            Err(e) => d.errors.push(format!("page {} could not be displayed: {e}", d.pages.len() + 1)),
        }
    }
}
