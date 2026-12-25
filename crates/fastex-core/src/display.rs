use crate::engine::Engine;
use fastex_display::Page;
use fastex_dvi::Converter;
use fastex_dvi::convert::PageStream;
use fastex_font::FontStore;
use std::rc::Rc;
use std::sync::Arc;

/// Takes a page, with its index and the store of its fonts. Returns whether that
/// changes what is shown.
pub type PageSink = Arc<dyn Fn(usize, &Arc<Page>, &FontStore) -> bool + Send + Sync>;

pub struct DisplayOutput {
    pub converter: Converter,
    pub store: FontStore,
    stream: Option<PageStream>,
    pub pages: Vec<Arc<Page>>,
    pub errors: Vec<String>,
    /// Gets each page as soon as it is made.
    pub on_page: Option<PageSink>,
    stream_snapshot: Option<(usize, Rc<PageStream>)>,
}

#[derive(Clone)]
pub struct DisplayMark {
    pages: usize,
    errors: usize,
    stream: Option<Rc<PageStream>>,
}

impl DisplayOutput {
    pub fn carried_state(&self) -> String {
        self.stream.as_ref().map(|s| s.carried_state()).unwrap_or_default()
    }

    pub(crate) fn add_page(&mut self, page: Page) {
        let page = Arc::new(page);
        if let Some(on_page) = &self.on_page {
            on_page(self.pages.len(), &page, &self.store);
        }
        self.pages.push(page);
    }

    pub fn mark(&mut self) -> DisplayMark {
        let converted = self.pages.len() + self.errors.len();
        let stream = match (&self.stream, &self.stream_snapshot) {
            (None, _) => None,
            (Some(_), Some((at, s))) if *at == converted => Some(s.clone()),
            (Some(s), _) => {
                let s = Rc::new(s.clone());
                self.stream_snapshot = Some((converted, s.clone()));
                Some(s)
            }
        };
        DisplayMark { pages: self.pages.len(), errors: self.errors.len(), stream }
    }

    pub fn rollback(&mut self, m: &DisplayMark) {
        self.pages.truncate(m.pages);
        self.errors.truncate(m.errors);
        self.stream = m.stream.as_deref().cloned();
        self.stream_snapshot = m.stream.clone().map(|s| (m.pages + m.errors, s));
    }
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
            on_page: None,
            stream_snapshot: None,
        }));
    }

    pub fn shipped_pages(&self) -> &[Arc<Page>] {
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
        let spans: Vec<_> = self
            .spans
            .shipped
            .iter()
            .filter_map(|&(offset, span)| Some((offset.checked_sub(content.start)?, span.id())))
            .collect();
        match converter.convert_page_with_spans(stream, &mut d.store, &bytes[content], &spans) {
            Ok(page) => d.add_page(page),
            Err(e) => d.errors.push(format!("page {} could not be displayed: {e}", d.pages.len() + 1)),
        }
    }
}
