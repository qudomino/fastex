use crate::arith::MAX_DIMEN;
use crate::build::INF_PENALTY;
use crate::codes;
use crate::engine::{Engine, R};
use crate::lists::{ADDITIONAL, EXACTLY};
use crate::node::*;
use crate::pack::{INF_BAD, badness};
use crate::segments::Uses;
use crate::state::Glue;
use crate::token::TokList;
use std::collections::BTreeMap;
use std::rc::Rc;

pub const EMPTY: u8 = 0;
pub const INSERTS_ONLY: u8 = 1;
pub const BOX_THERE: u8 = 2;

pub const AWFUL_BAD: i32 = 0o7777777777;
pub const EJECT_PENALTY: i32 = -INF_PENALTY;
pub const DEPLORABLE: i32 = 100000;

pub const TOP_MARK: usize = 0;
pub const FIRST_MARK: usize = 1;
pub const BOT_MARK: usize = 2;
pub const SPLIT_FIRST_MARK: usize = 3;
pub const SPLIT_BOT_MARK: usize = 4;

pub type MarkSet = [Option<TokList>; 5];

#[derive(Clone, Debug)]
pub struct PageIns {
    pub number: u16,
    pub split_up: bool,
    pub height: i32,
    pub broken_ptr: Option<usize>,
    pub broken_ins: usize,
    pub last_ins_ptr: usize,
    pub best_ins_ptr: Option<usize>,
}

#[derive(Default, Clone)]
pub struct PageBuilder {
    pub contents: u8,
    pub list: Vec<Node>,
    pub ins: Vec<PageIns>,
    pub max_depth: i32,
    pub best_break: usize,
    pub least_cost: i32,
    pub best_size: i32,
    pub class_marks: BTreeMap<i32, MarkSet>,
    pub output_can_end: bool,
}

fn precedes_break(n: Option<&Node>) -> bool {
    n.is_some_and(|n| n.node_type() < MATH_NODE)
}

fn node_height_depth(n: &Node) -> (i32, i32) {
    match n {
        Node::Box(b) => (b.height, b.depth),
        Node::Rule { height, depth, .. } => (*height, *depth),
        _ => (0, 0),
    }
}

impl Engine {
    pub fn page_contents_empty(&self) -> bool {
        self.page.contents == EMPTY
    }

    pub fn contrib_mut(&mut self) -> &mut Vec<Node> {
        match self.lists.nest.first_mut() {
            Some(outer) => &mut outer.list,
            None => &mut self.cur_list,
        }
    }

    pub fn marks_class(&self, class: usize, t: usize) -> Option<TokList> {
        self.page.class_marks.get(&(class as i32)).and_then(|m| m[t].clone())
    }

    fn page_goal(&self) -> i32 {
        self.page_so_far[0]
    }

    fn print_totals(&mut self) {
        self.print_scaled(self.page_so_far[1]);
        for (i, unit) in [(2, ""), (3, "fil"), (4, "fill"), (5, "filll")] {
            if self.page_so_far[i] != 0 {
                self.print_raw(" plus ");
                self.print_scaled(self.page_so_far[i]);
                self.print_raw(unit);
            }
        }
        if self.page_so_far[6] != 0 {
            self.print_raw(" minus ");
            self.print_scaled(self.page_so_far[6]);
        }
    }

    pub fn show_page_status(&mut self) {
        if self.page.list.is_empty() {
            return;
        }
        self.print_nl("### current page:");
        if self.output_active {
            self.print_raw(" (held over for next output)");
        }
        let list = self.page.list.clone();
        self.show_list(&list);
        if self.page.contents > EMPTY {
            self.print_nl("total height ");
            self.print_totals();
            self.print_nl(" goal height ");
            self.print_scaled(self.page_goal());
            let ins = self.page.ins.clone();
            for r in &ins {
                self.print_ln();
                self.print_esc("insert");
                let n = r.number as usize;
                self.print_int(n as i32);
                self.print_raw(" adds ");
                let count = self.st.eqtb.count(n);
                let t = if count == 1000 { r.height } else { self.ar.x_over_n(r.height, 1000).wrapping_mul(count) };
                self.print_scaled(t);
                if r.split_up {
                    let t = self.page.list[..=r.broken_ins]
                        .iter()
                        .filter(|q| matches!(q, Node::Ins(i) if i.number == r.number))
                        .count();
                    self.print_raw(", #");
                    self.print_int(t as i32);
                    self.print_raw(" might split");
                }
            }
        }
    }

    fn freeze_page_specs(&mut self, s: u8) {
        self.page.contents = s;
        self.page_so_far[0] = self.st.eqtb.dimen(codes::VSIZE_CODE);
        self.page.max_depth = self.st.eqtb.dimen(codes::MAX_DEPTH_CODE);
        self.page_so_far[7] = 0;
        self.page_so_far[1..=6].fill(0);
        self.page.least_cost = AWFUL_BAD;
        if self.int_par(codes::TRACING_PAGES_CODE) > 0 {
            self.begin_diagnostic();
            self.print_nl("%% goal height=");
            self.print_scaled(self.page_goal());
            self.print_raw(", max depth=");
            self.print_scaled(self.page.max_depth);
            self.end_diagnostic(false);
        }
    }

    pub fn start_new_page(&mut self) {
        self.page.contents = EMPTY;
        self.page.list.clear();
        self.last_glue = None;
        self.last_penalty = 0;
        self.last_kern = 0;
        self.last_node_type = -1;
        self.page_so_far[7] = 0;
        self.page.max_depth = 0;
    }

    pub fn box_error(&mut self, n: usize) -> R<()> {
        self.error()?;
        self.begin_diagnostic();
        self.print_nl("The following box has been deleted:");
        if let Some(b) = self.st.eqtb.box_register(n).clone() {
            self.show_list(&[Node::Box(b)]);
        }
        self.end_diagnostic(true);
        self.change_box(n as i32, None);
        Ok(())
    }

    pub fn ensure_vbox(&mut self, n: usize) -> R<()> {
        if let Some(b) = self.st.eqtb.box_register(n)
            && b.kind == BoxKind::H
        {
            if self.segments.trial.would_stop() {
                return Ok(());
            }
            self.print_err("Insertions can only be added to a vbox");
            self.help(&[
                "Tut tut: You're trying to \\insert into a",
                "\\box register that now contains an \\hbox.",
                "Proceed, and I'll discard its present contents.",
            ]);
            self.box_error(n)?;
        }
        Ok(())
    }

    fn infinite_shrink_on_page(&mut self) -> R<()> {
        if self.segments.trial.would_stop() {
            return Ok(());
        }
        self.print_err("Infinite glue shrinkage found on current page");
        self.help(&[
            "The page about to be output contains some infinitely",
            "shrinkable glue, e.g., `\\vss' or `\\vskip 0pt minus 1fil'.",
            "Such glue doesn't belong there; but you can safely proceed,",
            "since the offensive shrinkability has been made finite.",
        ]);
        self.error()
    }

    pub fn build_page(&mut self) -> R<()> {
        if self.contrib_mut().is_empty() || self.output_active {
            return Ok(());
        }
        let contributions = std::mem::take(self.contrib_mut());
        self.note_page_builder_call(&contributions);
        let result = self.contribute_to_page(contributions);
        self.page_builder_returned();
        result
    }

    pub(crate) fn contribute_to_page(&mut self, mut contrib: Vec<Node>) -> R<()> {
        let mut i = 0;
        while i < contrib.len() {
            let p = &contrib[i];
            self.last_penalty = 0;
            self.last_kern = 0;
            self.last_node_type = p.node_type() + 1;
            match p {
                Node::Glue(g) => self.last_glue = Some(g.spec),
                _ => {
                    self.last_glue = None;
                    match p {
                        Node::Penalty(v) => self.last_penalty = *v,
                        Node::Kern { width, .. } => self.last_kern = *width,
                        _ => {}
                    }
                }
            }
            enum Step {
                Contribute,
                UpdateHeights,
                Discard,
                Breakpoint(i32),
            }
            let step = match &contrib[i] {
                Node::Box(_) | Node::Rule { .. } => {
                    let (h, d) = node_height_depth(&contrib[i]);
                    if self.page.contents < BOX_THERE {
                        if self.page.contents == EMPTY {
                            self.freeze_page_specs(BOX_THERE);
                        } else {
                            self.page.contents = BOX_THERE;
                        }
                        let mut g = self.st.eqtb.glue(codes::TOP_SKIP_CODE);
                        g.width = if g.width > h { g.width - h } else { 0 };
                        let q = Node::Glue(GlueNode::skip_param(g, codes::TOP_SKIP_CODE));
                        if i > 0 {
                            i -= 1;
                            contrib[i] = q;
                        } else {
                            contrib.insert(0, q);
                        }
                        continue;
                    }
                    self.page_so_far[1] += self.page_so_far[7] + h;
                    self.page_so_far[7] = d;
                    Step::Contribute
                }
                Node::Whatsit(w) => {
                    if let Whatsit::Pdf(p) = &**w
                        && let Some((_, h, d)) = p.size()
                    {
                        self.page_so_far[1] += self.page_so_far[7] + h;
                        self.page_so_far[7] = d;
                    }
                    Step::Contribute
                }
                Node::Mark(_) => Step::Contribute,
                Node::Glue(_) => {
                    if self.page.contents < BOX_THERE {
                        Step::Discard
                    } else if precedes_break(self.page.list.last()) {
                        Step::Breakpoint(0)
                    } else {
                        Step::UpdateHeights
                    }
                }
                Node::Kern { .. } => {
                    if self.page.contents < BOX_THERE {
                        Step::Discard
                    } else if i + 1 == contrib.len() {
                        contrib.drain(..i);
                        *self.contrib_mut() = contrib;
                        return Ok(());
                    } else if matches!(contrib[i + 1], Node::Glue(_)) {
                        Step::Breakpoint(0)
                    } else {
                        Step::UpdateHeights
                    }
                }
                Node::Penalty(v) => {
                    if self.page.contents < BOX_THERE {
                        Step::Discard
                    } else {
                        Step::Breakpoint(*v)
                    }
                }
                Node::Ins(_) => {
                    self.append_insertion(&mut contrib[i])?;
                    Step::Contribute
                }
                _ => return Err(self.confusion("page")),
            };
            let step = match step {
                Step::Breakpoint(pi) => {
                    if pi < INF_PENALTY {
                        let b = self.page_badness();
                        let mut c = if b < AWFUL_BAD {
                            if pi <= EJECT_PENALTY {
                                pi
                            } else if b < INF_BAD {
                                b + pi + self.insert_penalties
                            } else {
                                DEPLORABLE
                            }
                        } else {
                            b
                        };
                        if self.insert_penalties >= 10000 {
                            c = AWFUL_BAD;
                        }
                        if self.int_par(codes::TRACING_PAGES_CODE) > 0 {
                            self.display_page_break_cost(b, pi, c);
                        }
                        if c <= self.page.least_cost {
                            self.page.best_break = self.page.list.len();
                            self.page.best_size = self.page_goal();
                            self.page.least_cost = c;
                            for r in &mut self.page.ins {
                                r.best_ins_ptr = Some(r.last_ins_ptr);
                            }
                        }
                        if c == AWFUL_BAD || pi <= EJECT_PENALTY {
                            if self.segments.trial.would_stop() {
                                return Ok(());
                            }
                            contrib.drain(..i);
                            i = 0;
                            *self.contrib_mut() = contrib;
                            self.fire_up()?;
                            if self.output_active {
                                return Ok(());
                            }
                            contrib = std::mem::take(self.contrib_mut());
                            continue;
                        }
                    }
                    if matches!(contrib[i], Node::Penalty(_)) { Step::Contribute } else { Step::UpdateHeights }
                }
                s => s,
            };
            match step {
                Step::UpdateHeights => {
                    if let Node::Glue(g) = &mut contrib[i] {
                        let q = g.spec;
                        self.page_so_far[2 + q.stretch_order as usize] += q.stretch;
                        self.page_so_far[6] += q.shrink;
                        if q.shrink_order != NORMAL && q.shrink != 0 {
                            self.infinite_shrink_on_page()?;
                            if let Node::Glue(g) = &mut contrib[i] {
                                g.spec.shrink_order = NORMAL;
                                g.is_zero_glue = false;
                            }
                        }
                        self.page_so_far[1] += self.page_so_far[7] + q.width;
                    } else if let Node::Kern { width, .. } = contrib[i] {
                        self.page_so_far[1] += self.page_so_far[7] + width;
                    }
                    self.page_so_far[7] = 0;
                    self.contribute(&mut contrib, &mut i);
                }
                Step::Contribute => self.contribute(&mut contrib, &mut i),
                Step::Discard => {
                    let p = std::mem::replace(&mut contrib[i], Node::Penalty(0));
                    i += 1;
                    if self.int_par(codes::SAVING_VDISCARDS_CODE) > 0 {
                        self.lists.page_discards.push(p);
                    }
                }
                Step::Breakpoint(_) => unreachable!("breakpoints are resolved into contributions above"),
            }
        }
        contrib.clear();
        *self.contrib_mut() = contrib;
        Ok(())
    }

    fn contribute(&mut self, contrib: &mut [Node], i: &mut usize) {
        if self.page_so_far[7] > self.page.max_depth {
            self.page_so_far[1] += self.page_so_far[7] - self.page.max_depth;
            self.page_so_far[7] = self.page.max_depth;
        }
        let p = std::mem::replace(&mut contrib[*i], Node::Penalty(0));
        self.page.list.push(p);
        *i += 1;
    }

    fn page_badness(&self) -> i32 {
        let (total, goal, s) = (self.page_so_far[1], self.page_so_far[0], &self.page_so_far);
        if total < goal {
            if s[3] != 0 || s[4] != 0 || s[5] != 0 { 0 } else { badness(goal - total, s[2]) }
        } else if total - goal > s[6] {
            AWFUL_BAD
        } else {
            badness(total - goal, s[6])
        }
    }

    fn display_page_break_cost(&mut self, b: i32, pi: i32, c: i32) {
        self.begin_diagnostic();
        self.print_nl("%");
        self.print_raw(" t=");
        self.print_totals();
        self.print_raw(" g=");
        self.print_scaled(self.page_goal());
        self.print_raw(" b=");
        if b == AWFUL_BAD {
            self.print_char(b'*' as u32);
        } else {
            self.print_int(b);
        }
        self.print_raw(" p=");
        self.print_int(pi);
        self.print_raw(" c=");
        if c == AWFUL_BAD {
            self.print_char(b'*' as u32);
        } else {
            self.print_int(c);
        }
        if c <= self.page.least_cost {
            self.print_char(b'#' as u32);
        }
        self.end_diagnostic(false);
    }

    fn append_insertion(&mut self, node: &mut Node) -> R<()> {
        let Node::Ins(p) = node else { unreachable!("append_insertion is given an insertion node") };
        if self.page.contents == EMPTY {
            self.freeze_page_specs(INSERTS_ONLY);
        }
        let n = p.number;
        let ni = n as usize;
        let at = self.page.ins.partition_point(|r| r.number < n);
        if self.page.ins.get(at).is_none_or(|r| r.number != n) {
            self.ensure_vbox(ni)?;
            let height = self.st.eqtb.box_register(ni).as_ref().map_or(0, |b| b.height + b.depth);
            self.page.ins.insert(
                at,
                PageIns {
                    number: n,
                    split_up: false,
                    height,
                    broken_ptr: None,
                    broken_ins: 0,
                    last_ins_ptr: 0,
                    best_ins_ptr: None,
                },
            );
            let q = self.st.eqtb.skip(ni);
            let count = self.st.eqtb.count(ni);
            let h = if count == 1000 { height } else { self.ar.x_over_n(height, 1000).wrapping_mul(count) };
            self.page_so_far[0] = self.page_so_far[0] - h - q.width;
            self.page_so_far[2 + q.stretch_order as usize] += q.stretch;
            self.page_so_far[6] += q.shrink;
            if q.shrink_order != NORMAL && q.shrink != 0 {
                if self.segments.trial.would_stop() {
                    return Ok(());
                }
                self.print_err("Infinite glue shrinkage inserted from ");
                self.print_esc("skip");
                self.print_int(ni as i32);
                self.help(&[
                    "The correction glue for page breaking with insertions",
                    "must have finite shrinkability. But you may proceed,",
                    "since the offensive shrinkability has been made finite.",
                ]);
                self.error()?;
            }
        }
        let here = self.page.list.len();
        if self.page.ins[at].split_up {
            self.insert_penalties += p.float_cost;
            return Ok(());
        }
        self.page.ins[at].last_ins_ptr = here;
        let s = &self.page_so_far;
        let delta = s[0] - s[1] - s[7] + s[6];
        let count = self.st.eqtb.count(ni);
        let h = if count == 1000 { p.height } else { self.ar.x_over_n(p.height, 1000).wrapping_mul(count) };
        let dimen = self.st.eqtb.dimen_register(ni);
        if (h <= 0 || h <= delta) && p.height + self.page.ins[at].height <= dimen {
            self.page_so_far[0] -= h;
            self.page.ins[at].height += p.height;
            return Ok(());
        }
        let mut w = if count <= 0 {
            MAX_DIMEN
        } else {
            let w = self.page_so_far[0] - self.page_so_far[1] - self.page_so_far[7];
            if count != 1000 { self.ar.x_over_n(w, count).wrapping_mul(1000) } else { w }
        };
        if w > dimen - self.page.ins[at].height {
            w = dimen - self.page.ins[at].height;
        }
        let depth = p.depth;
        let pm = Rc::make_mut(p);
        let (q, mut kept) = self.vert_break(&mut pm.list, w, depth)?;
        let q_penalty = q.map(|k| match pm.list[k] {
            Node::Penalty(v) => Some(v),
            _ => None,
        });
        self.page.ins[at].height += kept;
        if self.int_par(codes::TRACING_PAGES_CODE) > 0 {
            self.begin_diagnostic();
            self.print_nl("% split");
            self.print_int(ni as i32);
            self.print_raw(" to ");
            self.print_scaled(w);
            self.print_char(b',' as u32);
            self.print_scaled(kept);
            self.print_raw(" p=");
            match q_penalty {
                None => self.print_int(EJECT_PENALTY),
                Some(Some(v)) => self.print_int(v),
                Some(None) => self.print_char(b'0' as u32),
            }
            self.end_diagnostic(false);
        }
        if count != 1000 {
            kept = self.ar.x_over_n(kept, 1000).wrapping_mul(count);
        }
        self.page_so_far[0] -= kept;
        let r = &mut self.page.ins[at];
        r.split_up = true;
        r.broken_ptr = q;
        r.broken_ins = here;
        match q_penalty {
            None => self.insert_penalties += EJECT_PENALTY,
            Some(Some(v)) => self.insert_penalties += v,
            Some(None) => {}
        }
        Ok(())
    }

    /// Where to break a vertical list to get a box of height `h` and depth at most `d`,
    /// if not at its end, and the height and depth of the part before that.
    pub fn vert_break(&mut self, list: &mut [Node], h: i32, d: i32) -> R<(Option<usize>, i32)> {
        let mut prev = 0usize;
        let mut least_cost = AWFUL_BAD;
        let mut best_place = None;
        let mut best_height_plus_depth = 0;
        let mut active = [0i32; 7];
        let mut prev_dp = 0;
        let mut idx = 0;
        loop {
            enum Next {
                NotFound,
                UpdateHeights,
                Legal(i32),
            }
            let next = if idx == list.len() {
                Next::Legal(EJECT_PENALTY)
            } else {
                match &list[idx] {
                    Node::Box(_) | Node::Rule { .. } => {
                        let (ht, dp) = node_height_depth(&list[idx]);
                        active[1] += prev_dp + ht;
                        prev_dp = dp;
                        Next::NotFound
                    }
                    Node::Whatsit(w) => {
                        if let Whatsit::Pdf(p) = &**w
                            && let Some((_, h, d)) = p.size()
                        {
                            active[1] += prev_dp + h;
                            prev_dp = d;
                        }
                        Next::NotFound
                    }
                    Node::Mark(_) | Node::Ins(_) => Next::NotFound,
                    Node::Glue(_) => {
                        if precedes_break(list.get(prev).filter(|_| prev != idx)) {
                            Next::Legal(0)
                        } else {
                            Next::UpdateHeights
                        }
                    }
                    Node::Kern { .. } => {
                        if matches!(list.get(idx + 1), Some(Node::Glue(_))) {
                            Next::Legal(0)
                        } else {
                            Next::UpdateHeights
                        }
                    }
                    Node::Penalty(v) => Next::Legal(*v),
                    _ => return Err(self.confusion("vertbreak")),
                }
            };
            let next = match next {
                Next::Legal(pi) => {
                    if pi < INF_PENALTY {
                        let cur_height = active[1];
                        let mut b = if cur_height < h {
                            if active[3] != 0 || active[4] != 0 || active[5] != 0 {
                                0
                            } else {
                                badness(h - cur_height, active[2])
                            }
                        } else if cur_height - h > active[6] {
                            AWFUL_BAD
                        } else {
                            badness(cur_height - h, active[6])
                        };
                        if b < AWFUL_BAD {
                            b = if pi <= EJECT_PENALTY {
                                pi
                            } else if b < INF_BAD {
                                b + pi
                            } else {
                                DEPLORABLE
                            };
                        }
                        if b <= least_cost {
                            best_place = (idx < list.len()).then_some(idx);
                            least_cost = b;
                            best_height_plus_depth = cur_height + prev_dp;
                        }
                        if b == AWFUL_BAD || pi <= EJECT_PENALTY {
                            return Ok((best_place, best_height_plus_depth));
                        }
                    }
                    if matches!(list[idx], Node::Glue(_) | Node::Kern { .. }) {
                        Next::UpdateHeights
                    } else {
                        Next::NotFound
                    }
                }
                n => n,
            };
            if let Next::UpdateHeights = next {
                let width = match &mut list[idx] {
                    Node::Kern { width, .. } => *width,
                    Node::Glue(g) => {
                        let q = g.spec;
                        active[2 + q.stretch_order as usize] += q.stretch;
                        active[6] += q.shrink;
                        if q.shrink_order != NORMAL && q.shrink != 0 {
                            g.spec.shrink_order = NORMAL;
                            g.is_zero_glue = false;
                            self.infinite_shrink_in_split()?;
                        }
                        q.width
                    }
                    _ => unreachable!("only glue and kerns update the heights"),
                };
                active[1] += prev_dp + width;
                prev_dp = 0;
            }
            if prev_dp > d {
                active[1] += prev_dp - d;
                prev_dp = d;
            }
            prev = idx;
            idx += 1;
        }
    }

    fn infinite_shrink_in_split(&mut self) -> R<()> {
        if self.segments.trial.would_stop() {
            return Ok(());
        }
        if self.int_par(codes::IGNORE_PRIMITIVE_ERROR_CODE) % 2 != 0 {
            self.print_nl("");
            self.print_raw("ignored error: ");
            self.print_raw("Infinite glue shrinkage found in box being split");
            return Ok(());
        }
        self.print_err("Infinite glue shrinkage found in box being split");
        self.help(&[
            "The box you are \\vsplitting contains some infinitely",
            "shrinkable glue, e.g., `\\vss' or `\\vskip 0pt minus 1fil'.",
            "Such glue doesn't belong there; but you can safely proceed,",
            "since the offensive shrinkability has been made finite.",
        ]);
        self.error()
    }

    pub fn prune_page_top(&mut self, list: Vec<Node>, save_discards: bool, split_top: Glue) -> R<Vec<Node>> {
        let mut out = Vec::with_capacity(list.len() + 1);
        let mut it = list.into_iter();
        while let Some(p) = it.next() {
            match p {
                Node::Box(_) | Node::Rule { .. } => {
                    let (h, _) = node_height_depth(&p);
                    let mut g = split_top;
                    g.width = if g.width > h { g.width - h } else { 0 };
                    out.push(Node::Glue(GlueNode::skip_param(g, codes::SPLIT_TOP_SKIP_CODE)));
                    out.push(p);
                    out.extend(it);
                    break;
                }
                Node::Whatsit(_) | Node::Mark(_) | Node::Ins(_) => out.push(p),
                Node::Glue(_) | Node::Kern { .. } | Node::Penalty(_) => {
                    if save_discards {
                        self.segments.uses(Uses::OUTSIDE);
                        self.lists.split_discards.push(p);
                    }
                }
                _ => return Err(self.confusion("pruning")),
            }
        }
        Ok(out)
    }

    /// Forgets the marks and discarded items that the last `\vsplit` left.
    pub(crate) fn forget_last_split(&mut self) {
        self.segments.splits_a_box = true;
        self.lists.split_discards.clear();
        self.page.class_marks.retain(|_, m| {
            m[SPLIT_FIRST_MARK] = None;
            m[SPLIT_BOT_MARK] = None;
            m[BOT_MARK].is_some()
        });
        self.cur_mark[SPLIT_FIRST_MARK] = None;
        self.cur_mark[SPLIT_BOT_MARK] = None;
    }

    pub fn vsplit(&mut self, n: usize, h: i32) -> R<BoxRef> {
        let v = self.st.eqtb.box_register(n).clone();
        self.forget_last_split();
        let Some(v) = v else { return Ok(None) };
        if v.kind != BoxKind::V {
            self.print_err("");
            self.print_esc("vsplit");
            self.print_raw(" needs a ");
            self.print_esc("vbox");
            self.help(&[
                "The box you are trying to split is an \\hbox.",
                "I can't split such a box, so I'll leave it alone.",
            ]);
            self.error()?;
            return Ok(None);
        }
        let mut list = match Rc::try_unwrap(v) {
            Ok(b) => b.take_list(),
            Err(v) => v.list.clone(),
        };
        let d = self.st.eqtb.dimen(codes::SPLIT_MAX_DEPTH_CODE);
        let q = self.vert_break(&mut list, h, d)?.0.unwrap_or(list.len());
        let rest = list.split_off(q);
        for p in &list {
            if let Node::Mark(m) = p {
                self.segments.uses(Uses::OUTSIDE);
                if m.class != 0 {
                    let set = self.page.class_marks.entry(m.class).or_default();
                    if set[SPLIT_FIRST_MARK].is_none() {
                        set[SPLIT_FIRST_MARK] = Some(m.toks.clone());
                    }
                    set[SPLIT_BOT_MARK] = Some(m.toks.clone());
                } else {
                    if self.cur_mark[SPLIT_FIRST_MARK].is_none() {
                        self.cur_mark[SPLIT_FIRST_MARK] = Some(m.toks.clone());
                    }
                    self.cur_mark[SPLIT_BOT_MARK] = Some(m.toks.clone());
                }
            }
        }
        let save = self.int_par(codes::SAVING_VDISCARDS_CODE) > 0;
        let split_top = self.st.eqtb.glue(codes::SPLIT_TOP_SKIP_CODE);
        let rest = self.prune_page_top(rest, save, split_top)?;
        let remainder = if rest.is_empty() { None } else { Some(Rc::new(self.vpack(rest, 0, ADDITIONAL)?)) };
        self.change_box(n as i32, remainder);
        Ok(Some(Rc::new(self.vpackage(list, h, EXACTLY, d)?)))
    }
}
