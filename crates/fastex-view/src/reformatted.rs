//! Whether formatting left a document's pages as they were.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fastex_display::Page;
use fastex_display::spans::SpanTable;

use crate::bibliography::NamedFile;

/// The pages a build made.
#[derive(Default)]
pub struct Built {
    pub generation: u64,
    pub main: PathBuf,
    /// The editor's buffers it was made from.
    pub buffers: BTreeMap<PathBuf, Arc<str>>,
    /// The bibliographies it read, which are made in the background.
    pub bibliography: Vec<NamedFile>,
    pub pages: Vec<Arc<Page>>,
    pub spans: Option<Arc<SpanTable>>,
}

impl Built {
    /// The warning that the pages differ from those `before` formatting, naming the first
    /// place where they do.
    pub fn warning(&self, before: &Built) -> Option<String> {
        let same = |(a, b): (&Arc<Page>, &Arc<Page>)| Arc::ptr_eq(a, b) || a.content_hash() == b.content_hash();
        let equal = self.pages.iter().zip(&before.pages).take_while(|&pair| same(pair)).count();
        if equal == self.pages.len() && equal == before.pages.len() {
            return None;
        }
        let place = match (self.pages.get(equal), before.pages.get(equal)) {
            (Some(page), Some(old)) => self.first_difference(page, old),
            _ => None,
        };
        let from = place.map(|place| format!(", where it shows the text at {place}")).unwrap_or_default();
        Some(format!("fastex: formatting changed page {} of {}{from}. Undo restores it.", equal + 1, name(&self.main)))
    }

    /// The source of the first thing on `page` that is not on `old`, as a file and a line.
    fn first_difference(&self, page: &Page, old: &Page) -> Option<String> {
        let looks = |page: &Page, i: usize| {
            let item = page.items[i];
            (
                item.kind,
                item.transform,
                item.clip,
                item.paint,
                page.parameters(item.state),
                page.colors[item.color.0 as usize],
            )
        };
        let shared = page.items.len().min(old.items.len());
        let first = (0..shared).find(|&i| looks(page, i) != looks(old, i)).unwrap_or(shared);
        let spans = self.spans.as_ref()?;
        let span = page.items[first.min(page.items.len())..].iter().find_map(|item| spans.get(item.span?))?;
        Some(format!("{}:{}", name(spans.path(span.file)?), span.line))
    }
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use fastex_display::spans::SourceSpan;
    use fastex_display::{ColorIndex, Item, ItemKind};

    use super::*;

    fn built(positions: &[&[i32]]) -> Built {
        let mut spans = SpanTable::default();
        let file = spans.file(Path::new("chapters/one.tex"));
        let mut pages = Vec::new();
        for (n, xs) in positions.iter().enumerate() {
            let mut page = Page::new(100, 100);
            for (i, &x) in xs.iter().enumerate() {
                let line = 10 * n as u32 + i as u32 + 1;
                let span = spans.push(SourceSpan { file, line, column: Some(0) });
                let kind = ItemKind::Rule { x, y: 0, width: 1, height: 1 };
                page.items.push(Item { span: Some(span), ..Item::new(kind, ColorIndex::default()) });
            }
            pages.push(Arc::new(page));
        }
        Built { main: PathBuf::from("/work/main.tex"), pages, spans: Some(Arc::new(spans)), ..Built::default() }
    }

    #[test]
    fn equal_pages_give_no_warning() {
        assert_eq!(built(&[&[1, 2], &[3]]).warning(&built(&[&[1, 2], &[3]])), None);
    }

    #[test]
    fn the_first_difference_is_named() {
        let warning = built(&[&[1, 2], &[3, 5]]).warning(&built(&[&[1, 2], &[3, 4]])).unwrap();
        assert!(warning.contains("page 2 of main.tex") && warning.contains("one.tex:12"), "{warning}");
        let warning = built(&[&[1]]).warning(&built(&[&[1], &[2]])).unwrap();
        assert!(warning.contains("page 2 of main.tex."), "{warning}");
    }
}
