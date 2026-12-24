//! What a run holds at a mark that typeset material comes from later, to compare where in
//! the source it is from, which the hash of the state leaves out.

use crate::checkpoint::Unshipped;
use crate::engine::Engine;
use crate::input::InputLevel;
use crate::node::{BoxNode, from_same_places};
use crate::spans::{Side, Span, Spans};
use std::rc::Rc;

pub(crate) struct Held {
    unshipped: Rc<Unshipped>,
    /// The boxes that groups put back when they end. Those in registers are followed with
    /// the other locations of the state.
    saved_boxes: Vec<Rc<BoxNode>>,
    forms: Rc<Vec<Rc<BoxNode>>>,
    /// Of the engine, then of each file that is open.
    call_sites: Vec<Span>,
}

impl Held {
    /// Whether what two equal states hold also comes from the same places.
    pub fn is_from_same_places(&self, o: &Held, spans: &Spans) -> bool {
        let same_place = |a: Span, b: Span| spans.same_place(a, b);
        let same_boxes = |a: &[Rc<BoxNode>], b: &[Rc<BoxNode>]| {
            let same = |a: &Rc<BoxNode>, b| Rc::ptr_eq(a, b) || from_same_places(&a.list, &b.list, &same_place);
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        };
        self.call_sites.len() == o.call_sites.len()
            && self.call_sites.iter().zip(&o.call_sites).all(|(&a, &b)| same_place(a, b))
            && self.unshipped.lists().zip(o.unshipped.lists()).all(|(a, b)| from_same_places(a, b, &same_place))
            && same_boxes(&self.saved_boxes, &o.saved_boxes)
            && (Rc::ptr_eq(&self.forms, &o.forms) || same_boxes(&self.forms, &o.forms))
    }
}

impl Engine {
    pub(crate) fn held(&mut self, unshipped: Rc<Unshipped>) -> Held {
        let files = self.input_stack.iter().chain([&self.cur]).filter_map(|level| match level {
            InputLevel::File(f) => Some(f.outer_call_site),
            _ => None,
        });
        let sites = [self.spans.call_site].into_iter().chain(files);
        Held {
            unshipped,
            saved_boxes: self.save.saved_boxes().map(|(_, b)| b.clone()).collect(),
            forms: self.pdf.objs.forms.clone(),
            call_sites: sites.map(|site| self.spans.intern(site, Side::End)).collect(),
        }
    }
}
