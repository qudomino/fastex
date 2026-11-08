use crate::codes;
use crate::engine::{Engine, R};
use crate::node::{BoxKind, BoxNode, Node};
use crate::token::TokList;
use std::rc::Rc;

impl Engine {
    pub fn page_contents_empty(&self) -> bool {
        true
    }

    pub fn cur_list_is_empty(&self) -> bool {
        self.cur_list.is_empty()
    }

    pub fn fetch_from_tail(&mut self, m: u32) {
        let Some(tail) = self.cur_list.last() else { return };
        match (m, tail) {
            (codes::INT_VAL, Node::Penalty(p)) => self.cur_val = *p,
            (codes::DIMEN_VAL, Node::Kern { width, .. }) => self.cur_val = *width,
            (codes::GLUE_VAL, Node::Glue { glue, .. }) => self.cur_glue = *glue,
            (codes::LAST_NODE_TYPE_CODE, n) => self.cur_val = node_type(n) + 1,
            _ => {}
        }
    }

    pub fn marks_class(&self, _class: usize, _t: usize) -> Option<TokList> {
        None
    }

    pub fn alter_box_dimen(&mut self, b: usize, which: u32, v: i32) {
        if let Some(bx) = self.st.eqtb.boxes[b].v.clone() {
            let mut nb = BoxNode::new(bx.kind, bx.width, bx.height, bx.depth, bx.list.clone());
            nb.shift = bx.shift;
            nb.glue_set = bx.glue_set;
            nb.glue_sign = bx.glue_sign;
            nb.glue_order = bx.glue_order;
            match which {
                codes::WIDTH_OFFSET => nb.width = v,
                codes::HEIGHT_OFFSET => nb.height = v,
                _ => nb.depth = v,
            }
            nb.rehash();
            let level = self.st.eqtb.boxes[b].level;
            self.st.write(crate::state::Loc::Box(b as u16), Some(Rc::new(nb)), level);
        }
    }

    pub fn set_box(&mut self, _global: bool) -> R<()> {
        self.scan_register_num()?;
        self.scan_optional_equals()?;
        self.print_err("Box construction is not implemented yet");
        self.help(&["fastex cannot build boxes before the typesetting slice exists."]);
        self.error()
    }

    pub fn box_end_group(&mut self) -> R<()> {
        Err(self.confusion("box group"))
    }

    pub fn show_activities(&mut self) {
        self.print_nl("");
        self.print_ln();
        self.print_nl("### ");
        self.print_mode(self.mode);
        self.print_raw(" entered at line 0");
        let list = self.cur_list.clone();
        self.show_node_list(&list, self.int_par(codes::SHOW_BOX_DEPTH_CODE), self.int_par(codes::SHOW_BOX_BREADTH_CODE).max(1));
        self.print_nl("prevdepth ");
        if self.prev_depth <= codes::IGNORE_DEPTH {
            self.print_raw("ignored");
        } else {
            self.print_scaled(self.prev_depth);
        }
        if self.prev_graf != 0 {
            self.print_raw(", prevgraf ");
            self.print_int(self.prev_graf);
            self.print_raw(if self.prev_graf != 1 { " lines" } else { " line" });
        }
    }

    pub fn show_save_groups(&mut self) {}

    pub fn show_box(&mut self, b: &Rc<BoxNode>, depth: i32, breadth: i32) {
        let breadth = if breadth <= 0 { 5 } else { breadth };
        self.show_node_list(&[Node::Box(b.clone())], depth, breadth);
    }

    fn show_node_list(&mut self, list: &[Node], depth_threshold: i32, breadth_max: i32) {
        if self.node_prefix.len() as i32 > depth_threshold {
            if !list.is_empty() {
                self.print_raw(" []");
            }
            return;
        }
        for (n, node) in list.iter().enumerate() {
            self.print_ln();
            let prefix = self.node_prefix.clone();
            self.print_raw(&prefix);
            if n as i32 >= breadth_max {
                self.print_raw("etc.");
                return;
            }
            match node {
                Node::Char { font, c } => {
                    self.print_font_id(*font);
                    self.print_char(b' ' as u32);
                    self.print(*c);
                }
                Node::Rule { width, height, depth } => {
                    self.print_esc("rule(");
                    self.print_rule_dimen(*height);
                    self.print_char(b'+' as u32);
                    self.print_rule_dimen(*depth);
                    self.print_raw(")x");
                    self.print_rule_dimen(*width);
                }
                Node::Glue { glue, .. } => {
                    self.print_esc("glue");
                    self.print_char(b' ' as u32);
                    self.print_spec(glue, "");
                }
                Node::Kern { width, subtype } => {
                    if *subtype != 99 {
                        self.print_esc("kern");
                        if *subtype != 0 {
                            self.print_char(b' ' as u32);
                        }
                        self.print_scaled(*width);
                        if *subtype == 2 {
                            self.print_raw(" (for accent)");
                        }
                    } else {
                        self.print_esc("mkern");
                        self.print_scaled(*width);
                        self.print_raw("mu");
                    }
                }
                Node::Penalty(p) => {
                    self.print_esc("penalty ");
                    self.print_int(*p);
                }
                Node::Box(b) => {
                    self.print_esc(if b.kind == BoxKind::H { "h" } else { "v" });
                    self.print_raw("box(");
                    self.print_scaled(b.height);
                    self.print_char(b'+' as u32);
                    self.print_scaled(b.depth);
                    self.print_raw(")x");
                    self.print_scaled(b.width);
                    if b.shift != 0 {
                        self.print_raw(", shifted ");
                        self.print_scaled(b.shift);
                    }
                    self.node_prefix.push('.');
                    let inner = b.list.clone();
                    self.show_node_list(&inner, depth_threshold, breadth_max);
                    self.node_prefix.pop();
                }
            }
        }
    }

    fn print_rule_dimen(&mut self, d: i32) {
        if d == crate::node::RUNNING {
            self.print_char(b'*' as u32);
        } else {
            self.print_scaled(d);
        }
    }
}

fn node_type(n: &Node) -> i32 {
    match n {
        Node::Char { .. } => -1,
        Node::Box(b) if b.kind == BoxKind::H => 0,
        Node::Box(_) => 1,
        Node::Rule { .. } => 2,
        Node::Glue { .. } => 10,
        Node::Kern { .. } => 11,
        Node::Penalty(_) => 12,
    }
}
