use crate::codes;
use crate::engine::{Engine, R};
use crate::hash::{Domain, H128, Stream};
use crate::node::{Node, list_hash};

pub const NEST_SIZE: usize = 500;

#[derive(Clone, Debug)]
pub struct ListState {
    pub mode: i32,
    pub list: Vec<Node>,
    pub prev_graf: i32,
    pub mode_line: i32,
    pub mode_line_file: Option<u32>,
    pub prev_depth: i32,
    pub space_factor: i32,
    pub clang: i32,
    pub math: crate::math::MathAux,
}

impl ListState {
    fn hash_into(&self, s: &mut Stream) {
        s.push(((self.mode as u32 as u64) << 32) | self.prev_graf as u32 as u64);
        s.push(((self.mode_line.signum() as u32 as u64) << 32) | self.prev_depth as u32 as u64);
        s.push(((self.space_factor as u32 as u64) << 32) | self.clang as u32 as u64);
        let h = list_hash(&self.list);
        s.push(h.0);
        s.push(h.1);
        self.math.hash_into(s);
    }
}

#[derive(Default)]
pub struct Lists {
    pub nest: Vec<ListState>,
    pub mode_line: i32,
    pub mode_line_file: Option<u32>,
    pub clang: i32,
    pub cancel_boundary: bool,
    pub adjust: Option<Vec<Node>>,
    pub pre_adjust: Option<Vec<Node>>,
    pub pack_begin_line: i32,
    pub pack_begin_file: Option<u32>,
    pub font_in_short_display: u32,
    pub reswitch: bool,
    pub page_discards: Vec<Node>,
    pub split_discards: Vec<Node>,
    pub main_loop_flags: [bool; 4],
    pub auto_kern_tail: bool,
    pub set_box_forbidden: bool,
    pub just_box: Option<std::rc::Rc<crate::node::BoxNode>>,
    pub lr_save: Vec<u8>,
    pub breaker: Box<crate::linebreak::Breaker>,
    pub math: crate::math::MathAux,
    pub align: crate::align::Alignments,
}

#[derive(Clone, Debug)]
pub struct NestSnapshot {
    levels: Vec<ListState>,
    top: ListState,
}

impl NestSnapshot {
    pub fn mode_lines(&self) -> impl Iterator<Item = i32> + '_ {
        self.levels.iter().chain(std::iter::once(&self.top)).map(|l| l.mode_line)
    }

    pub fn hash(&self) -> H128 {
        let mut s = Stream::new(Domain::Node);
        s.push(self.levels.len() as u64);
        for l in self.levels.iter().chain(std::iter::once(&self.top)) {
            l.hash_into(&mut s);
        }
        s.finish()
    }
}

impl Engine {
    /// The current level without its list, which at the outermost level holds what waits
    /// for the page builder.
    pub(crate) fn main_list_state(&self) -> ListState {
        ListState {
            mode: self.mode,
            list: Vec::new(),
            prev_graf: self.prev_graf,
            mode_line: self.lists.mode_line,
            mode_line_file: self.lists.mode_line_file,
            prev_depth: self.prev_depth,
            space_factor: self.space_factor,
            clang: self.lists.clang,
            math: self.lists.math.clone(),
        }
    }

    fn current_list_state(&self) -> ListState {
        ListState { list: self.cur_list.clone(), ..self.main_list_state() }
    }

    pub(crate) fn install_list_state(&mut self, l: ListState) {
        self.mode = l.mode;
        self.cur_list = l.list;
        self.prev_graf = l.prev_graf;
        self.lists.mode_line = l.mode_line;
        self.lists.mode_line_file = l.mode_line_file;
        self.prev_depth = l.prev_depth;
        self.space_factor = l.space_factor;
        self.lists.clang = l.clang;
        self.lists.math = l.math;
    }

    pub fn nest_ptr(&self) -> usize {
        self.lists.nest.len()
    }

    pub fn push_nest(&mut self) -> R<()> {
        if self.lists.nest.len() == NEST_SIZE {
            return Err(self.overflow("semantic nest size", NEST_SIZE));
        }
        let saved = ListState {
            mode: self.mode,
            list: std::mem::take(&mut self.cur_list),
            prev_graf: self.prev_graf,
            mode_line: self.lists.mode_line,
            mode_line_file: self.lists.mode_line_file,
            prev_depth: self.prev_depth,
            space_factor: self.space_factor,
            clang: self.lists.clang,
            math: std::mem::take(&mut self.lists.math),
        };
        self.lists.nest.push(saved);
        self.prev_graf = 0;
        self.lists.mode_line = self.line;
        self.lists.mode_line_file = self.line_file;
        Ok(())
    }

    pub fn pop_nest(&mut self) -> Vec<Node> {
        let below = self.lists.nest.pop().expect("pop_nest is never called at the outermost semantic level");
        let list = std::mem::take(&mut self.cur_list);
        self.install_list_state(below);
        list
    }

    pub fn nest_snapshot(&self) -> NestSnapshot {
        NestSnapshot { levels: self.lists.nest.clone(), top: self.current_list_state() }
    }

    pub fn restore_nest(&mut self, s: NestSnapshot) {
        self.lists.nest = s.levels;
        self.install_list_state(s.top);
    }

    pub fn nest_hash(&self) -> H128 {
        self.nest_snapshot().hash()
    }

    pub fn enclosing_vertical_level(&self) -> Option<usize> {
        if self.mode.unsigned_abs() == codes::VMODE {
            return None;
        }
        let i = self.lists.nest.iter().rposition(|l| l.mode.unsigned_abs() == codes::VMODE);
        Some(i.expect("the outermost semantic level is vertical"))
    }

    pub fn enclosing_prev_graf(&mut self) -> i32 {
        match self.enclosing_vertical_level() {
            None => {
                self.prev_graf_read();
                self.prev_graf
            }
            Some(i) => {
                self.segments.prev_graf_read_at(i);
                self.lists.nest[i].prev_graf
            }
        }
    }

    pub fn set_enclosing_prev_graf(&mut self, v: i32) {
        match self.enclosing_vertical_level() {
            None => {
                self.prev_graf = v;
                self.prev_graf_set();
            }
            Some(i) => {
                self.lists.nest[i].prev_graf = v;
                self.segments.prev_graf_set_at(i);
            }
        }
    }

    /// Notes that `\prevgraf` of the list being built is used.
    pub(crate) fn prev_graf_read(&mut self) {
        self.segments.prev_graf_read_at(self.lists.nest.len());
    }

    pub(crate) fn prev_graf_set(&mut self) {
        self.segments.prev_graf_set_at(self.lists.nest.len());
    }

    pub fn show_activities(&mut self) {
        let mut levels = self.lists.nest.clone();
        levels.push(self.current_list_state());
        self.print_nl("");
        self.print_ln();
        for (p, l) in levels.iter().enumerate().rev() {
            let m = l.mode;
            self.print_nl("### ");
            self.print_mode(m);
            self.print_raw(" entered at line ");
            self.line_number_read();
            self.print_int(l.mode_line.abs());
            if m == codes::HMODE as i32 && l.prev_graf != 0o40600000 {
                self.print_raw(" (language");
                self.print_int(l.prev_graf % 0o200000);
                self.print_raw(":hyphenmin");
                self.print_int(l.prev_graf / 0o20000000);
                self.print_char(b',' as u32);
                self.print_int((l.prev_graf / 0o200000) % 0o100);
                self.print_char(b')' as u32);
            }
            if l.mode_line < 0 {
                self.print_raw(" (\\output routine)");
            }
            if p == 0 {
                self.show_page_status();
                if !l.list.is_empty() {
                    self.print_nl("### recent contributions:");
                }
            }
            self.show_list(&l.list);
            match m.unsigned_abs() / (crate::cmd::Cmd::MAX_COMMAND.0 as u32 + 1) {
                0 => {
                    self.print_nl("prevdepth ");
                    if l.prev_depth <= self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE) {
                        self.print_raw("ignored");
                    } else {
                        self.print_scaled(l.prev_depth);
                    }
                    self.segments.prev_graf_read_at(p);
                    if l.prev_graf != 0 {
                        self.print_raw(", prevgraf ");
                        self.print_int(l.prev_graf);
                        self.print_raw(" line");
                        if l.prev_graf != 1 {
                            self.print_char(b's' as u32);
                        }
                    }
                }
                1 => {
                    self.print_nl("spacefactor ");
                    self.print_int(l.space_factor);
                    if m > 0 && l.clang > 0 {
                        self.print_raw(", current language ");
                        self.print_int(l.clang);
                    }
                }
                _ => {
                    if let Some(f) = &l.math.incompleat_noad {
                        self.print_raw("this will begin denominator of:");
                        self.show_list(&[Node::Fraction(f.clone())]);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::Engine;
    use crate::input::FileSystem;
    use crate::node::Node;

    #[test]
    fn restoring_a_nest_snapshot_restores_lists_modes_and_hash() {
        let mut e = Engine::new(FileSystem::new(std::env::temp_dir()));
        e.cur_list.push(Node::Penalty(1));
        e.push_nest().unwrap();
        e.mode = -(crate::codes::HMODE as i32);
        e.space_factor = 1000;
        e.cur_list.push(Node::kern(5, crate::node::EXPLICIT));
        let snap = e.nest_snapshot();
        let h = e.nest_hash();
        e.cur_list.push(Node::Penalty(2));
        e.space_factor = 999;
        assert_ne!(e.nest_hash(), h);
        let inner = e.pop_nest();
        assert_eq!(inner.len(), 2);
        e.restore_nest(snap);
        assert_eq!(e.nest_hash(), h);
        assert_eq!(e.nest_ptr(), 1);
        assert_eq!(e.cur_list.len(), 1);
        e.pop_nest();
        assert!(matches!(e.cur_list[..], [Node::Penalty(1)]));
    }
}
