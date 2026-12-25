use crate::cmd::Cmd;
use crate::codes;
use crate::engine::{Engine, R};
use crate::hash::{H128, h3};
use crate::input::{InputLevel, TokLevel, TokenType};
use crate::node::BoxNode;
use crate::print::REGISTER_FLAG;
use crate::state::{LEVEL_ONE, Level, Loc, MacroRef, Meaning, SavedBase, Slot, Slots, Val, Value};
use crate::token::Token;
use std::rc::Rc;

pub const SAVE_SIZE: usize = 200_000;
pub const MAX_LEVEL: Level = 255;

#[derive(Clone)]
pub enum SaveEntry {
    Boundary {
        group: u8,
        boundary: usize,
        line: i32,
    },
    Restore {
        loc: Loc,
        old: Value,
        level: Level,
        base: SavedBase,
    },
    InsertToken(Token),
    Int(i32),
    /// e-TeX's `restore_sa`: the sparse-register saves of an enclosing level, put
    /// aside when the first sparse register is saved at a deeper one.
    RestoreSa {
        chain: Vec<SparseSave>,
        level: Level,
    },
}

/// A saved value of a register above 255, which e-TeX keeps in a sparse array and
/// saves on a chain of its own rather than on the save stack.
#[derive(Clone)]
pub struct SparseSave {
    loc: Loc,
    old: Value,
    level: Level,
    base: SavedBase,
}

fn is_sparse(loc: Loc) -> bool {
    matches!(loc, Loc::Count(n) | Loc::Dimen(n) | Loc::Skip(n) | Loc::MuSkip(n) | Loc::Toks(n) | Loc::Box(n) if n > 255)
}

impl SparseSave {
    fn for_another_run(&self) -> SparseSave {
        SparseSave { base: SavedBase::NONE, ..self.clone() }
    }
}

impl SaveEntry {
    fn for_another_run(&self, lines: i32) -> SaveEntry {
        match self {
            SaveEntry::Boundary { group, boundary, line } => {
                SaveEntry::Boundary { group: *group, boundary: *boundary, line: line + lines }
            }
            SaveEntry::Restore { loc, old, level, .. } => {
                SaveEntry::Restore { loc: *loc, old: old.clone(), level: *level, base: SavedBase::NONE }
            }
            SaveEntry::RestoreSa { chain, level } => {
                SaveEntry::RestoreSa { chain: chain.iter().map(SparseSave::for_another_run).collect(), level: *level }
            }
            e => e.clone(),
        }
    }

    fn hash(&self, depth: usize) -> H128 {
        let (a, b) = match self {
            SaveEntry::Boundary { group, boundary, line } => {
                (1, ((*group as u64) << 56) ^ ((*boundary as u64) << 24) ^ line.signum() as u32 as u64)
            }
            SaveEntry::Restore { loc, old, level, .. } => (loc.key(), old.hash64() ^ ((*level as u64) << 48)),
            SaveEntry::InsertToken(t) => (2, t.0 as u64),
            SaveEntry::Int(v) => (3, *v as u32 as u64),
            SaveEntry::RestoreSa { chain, level } => (4, chain_hash(chain).0 ^ ((*level as u64) << 48)),
        };
        h3(depth as u64, a, b)
    }
}

fn chain_hash(chain: &[SparseSave]) -> H128 {
    chain
        .iter()
        .enumerate()
        .fold(H128::default(), |h, (i, s)| h ^ h3(i as u64, s.loc.key(), s.old.hash64() ^ ((s.level as u64) << 48)))
}

#[derive(Default, Clone)]
pub struct SaveStack {
    entries: Vec<SaveEntry>,
    sa_chain: Vec<SparseSave>,
    sa_level: Level,
    /// The fewest entries there have been since [`SaveStack::watch_floor`].
    floor: usize,
}

impl SaveStack {
    pub fn push(&mut self, e: SaveEntry) {
        crate::stats::bump(crate::stats::Counter::SavePush);
        self.entries.push(e);
    }

    pub fn pop(&mut self) -> Option<SaveEntry> {
        let popped = self.entries.pop();
        self.floor = self.floor.min(self.entries.len());
        popped
    }

    pub fn watch_floor(&mut self) {
        self.floor = self.entries.len();
    }

    pub fn floor(&self) -> usize {
        self.floor
    }

    /// The entries above the first `floor`.
    pub fn above(&self, floor: usize) -> SaveStack {
        SaveStack {
            entries: self.entries[floor..].to_vec(),
            sa_chain: self.sa_chain.clone(),
            sa_level: self.sa_level,
            floor,
        }
    }

    /// Replaces the entries above `recorded`'s floor with its own. `lines_added` says by how
    /// much the line of the group that begins at an entry moves.
    pub fn continue_with(&mut self, recorded: &SaveStack, lines_added: impl Fn(usize) -> i32) {
        self.entries.truncate(recorded.floor);
        let entries = recorded.entries.iter().zip(recorded.floor..);
        self.entries.extend(entries.map(|(e, i)| e.for_another_run(lines_added(i))));
        self.sa_chain = recorded.sa_chain.iter().map(SparseSave::for_another_run).collect();
        self.sa_level = recorded.sa_level;
    }

    /// The macros saved in each of the entries, and the number of the first entry, which
    /// is not 0 in what [`SaveStack::above`] gives.
    pub fn saved_macros(&self) -> (usize, impl Iterator<Item = Option<&MacroRef>>) {
        let macros = self.entries.iter().map(|e| match e {
            SaveEntry::Restore { old: Value::Meaning(Meaning::Macro(m)), .. } => Some(m),
            _ => None,
        });
        (self.floor, macros)
    }

    /// The boxes that the groups in progress put back when they end.
    pub(crate) fn saved_boxes(&self) -> impl Iterator<Item = (Loc, &Rc<BoxNode>)> {
        let in_entries = self.entries.iter().flat_map(|e| {
            let (old, chain) = match e {
                SaveEntry::Restore { loc, old, .. } => (Some((*loc, old)), &[][..]),
                SaveEntry::RestoreSa { chain, .. } => (None, &chain[..]),
                _ => (None, &[][..]),
            };
            old.into_iter().chain(chain.iter().map(|s| (s.loc, &s.old)))
        });
        in_entries.chain(self.sa_chain.iter().map(|s| (s.loc, &s.old))).filter_map(|(loc, value)| match value {
            Value::Box(b) => Some((loc, b.as_ref()?)),
            _ => None,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, i: usize) -> &SaveEntry {
        &self.entries[i]
    }

    pub fn hash(&self) -> H128 {
        if cfg!(feature = "no-journal") {
            return H128::default();
        }
        let sparse = h3(5, chain_hash(&self.sa_chain).0, self.sa_level as u64);
        self.entries.iter().enumerate().fold(sparse, |h, (depth, e)| h ^ e.hash(depth))
    }

    fn save_old(&mut self, cur_level: Level, loc: Loc, old: Value, level: Level, base: SavedBase) {
        if !is_sparse(loc) {
            self.push(SaveEntry::Restore { loc, old, level, base });
            return;
        }
        if cur_level != self.sa_level {
            let chain = std::mem::take(&mut self.sa_chain);
            self.push(SaveEntry::RestoreSa { chain, level: self.sa_level });
            self.sa_level = cur_level;
        }
        self.sa_chain.push(SparseSave { loc, old, level, base });
    }

    /// The saved meanings whose bodies were expanded from a line number, which
    /// [`SaveStack::hash`] leaves out. Sparse saves hold registers only.
    pub fn line_number_hash(&self) -> H128 {
        let mut h = H128::default();
        for (depth, e) in self.entries.iter().enumerate() {
            if let SaveEntry::Restore { loc, old: Value::Meaning(m), level, .. } = e
                && let Some(v) = m.line_number_hash64()
            {
                h ^= h3(depth as u64, loc.key(), v ^ ((*level as u64) << 48));
            }
        }
        h
    }

    /// The locations saved in the innermost `groups` groups.
    pub fn saved_in(&self, groups: usize) -> impl Iterator<Item = (Loc, SavedBase)> + '_ {
        let mut boundaries = 0;
        let innermost = self.entries.iter().rev().take_while(move |e| {
            let within = boundaries < groups;
            boundaries += matches!(e, SaveEntry::Boundary { .. }) as usize;
            within
        });
        let chain = if groups > 0 { &self.sa_chain[..] } else { &[] };
        let sparse = |c: &'_ SparseSave| (c.loc, c.base);
        chain.iter().map(sparse).chain(innermost.flat_map(move |e| {
            let (one, many): (_, &[SparseSave]) = match e {
                SaveEntry::Restore { loc, base, .. } => (Some((*loc, *base)), &[]),
                SaveEntry::RestoreSa { chain, .. } => (None, chain),
                _ => (None, &[]),
            };
            one.into_iter().chain(many.iter().map(sparse))
        }))
    }

    pub fn boundary_lines(&self) -> impl Iterator<Item = i32> + '_ {
        self.entries.iter().filter_map(|e| match e {
            SaveEntry::Boundary { line, .. } => Some(*line),
            _ => None,
        })
    }
}

impl Engine {
    pub fn new_save_level(&mut self, group: u32) -> R<()> {
        if self.save.len() + 7 > SAVE_SIZE {
            return Err(self.overflow("save size", SAVE_SIZE));
        }
        if self.cur_level == MAX_LEVEL {
            return Err(self.overflow("grouping levels", MAX_LEVEL as usize));
        }
        self.save.push(SaveEntry::Boundary {
            group: self.cur_group as u8,
            boundary: self.cur_boundary,
            line: self.line,
        });
        self.cur_boundary = self.save.len();
        self.cur_group = group;
        if self.int_par(codes::TRACING_GROUPS_CODE) > 0 {
            self.group_trace(false);
        }
        self.cur_level += 1;
        if self.prov.enabled {
            self.note_group(true);
        }
        Ok(())
    }

    fn boundary_entry(&self, boundary: usize) -> (u32, usize, i32) {
        match boundary.checked_sub(1).map(|i| self.save.get(i)) {
            Some(SaveEntry::Boundary { group, boundary, line }) => (*group as u32, *boundary, *line),
            _ => (codes::BOTTOM_LEVEL, 0, 0),
        }
    }

    pub fn print_group(&mut self, entered: bool) {
        let line = self.boundary_entry(self.cur_boundary).2;
        self.print_group_at(self.cur_group, self.cur_level, line, entered);
    }

    fn print_group_at(&mut self, group: u32, level: Level, line: i32, entered: bool) {
        let name = match group {
            codes::BOTTOM_LEVEL => {
                self.print_raw("bottom level");
                return;
            }
            codes::SIMPLE_GROUP => "simple",
            codes::SEMI_SIMPLE_GROUP => "semi simple",
            codes::HBOX_GROUP => "hbox",
            codes::ADJUSTED_HBOX_GROUP => "adjusted hbox",
            codes::VBOX_GROUP => "vbox",
            codes::VTOP_GROUP => "vtop",
            codes::ALIGN_GROUP => "align",
            codes::NO_ALIGN_GROUP => "no align",
            codes::OUTPUT_GROUP => "output",
            codes::DISC_GROUP => "disc",
            codes::INSERT_GROUP => "insert",
            codes::VCENTER_GROUP => "vcenter",
            codes::MATH_CHOICE_GROUP => "math choice",
            codes::MATH_SHIFT_GROUP => "math shift",
            codes::MATH_LEFT_GROUP => "math left",
            _ => "math",
        };
        self.print_raw(name);
        self.print_raw(" group (level ");
        self.print_int(level as i32);
        self.print_char(b')' as u32);
        self.line_number_read();
        if line != 0 {
            self.print_raw(if entered { " entered at line " } else { " at line " });
            self.print_int(line);
        }
    }

    pub fn group_warning(&mut self) {
        let mut i = self.in_open;
        let mut w = false;
        let mut base = self.input_stack.len();
        let enclosing = self.boundary_entry(self.cur_boundary).1;
        while i > 0 && self.grp_stack[i] == self.cur_boundary {
            if self.int_par(codes::TRACING_NESTING_CODE) > 0 {
                w |= self.input_file_reported(&mut base, i);
            }
            self.grp_stack[i] = enclosing;
            i -= 1;
        }
        if w {
            self.print_nl("Warning: end of ");
            self.print_group(true);
            self.print_raw(" of a different file");
            self.print_ln();
            self.nesting_warning_epilogue();
        }
    }

    pub fn if_warning(&mut self) {
        let mut i = self.in_open;
        let mut w = false;
        let mut base = self.input_stack.len();
        let cond_ptr = self.cond_stack.len();
        while self.if_stack[i] == cond_ptr {
            if self.int_par(codes::TRACING_NESTING_CODE) > 0 {
                w |= self.input_file_reported(&mut base, i);
            }
            self.if_stack[i] = cond_ptr - 1;
            if i == 0 {
                break;
            }
            i -= 1;
        }
        if w {
            self.print_nl("Warning: end of ");
            self.print_cmd_chr(Cmd::IF_TEST, self.cur_if as u32);
            self.print_if_line(self.if_line);
            self.print_raw(" of a different file");
            self.print_ln();
            self.nesting_warning_epilogue();
        }
    }

    pub fn file_warning(&mut self) {
        let mut boundary = self.cur_boundary;
        let mut level = self.cur_level;
        let mut group = self.cur_group;
        while self.grp_stack[self.in_open] != boundary {
            level -= 1;
            self.print_nl("Warning: end of file when ");
            let (outer_group, outer_boundary, line) = self.boundary_entry(boundary);
            self.print_group_at(group, level, line, true);
            self.print_raw(" is incomplete");
            group = outer_group;
            boundary = outer_boundary;
        }
        let (mut cur_if, mut if_limit, mut if_line) = (self.cur_if, self.if_limit, self.if_line);
        let mut depth = self.cond_stack.len();
        while self.if_stack[self.in_open] != depth {
            self.print_nl("Warning: end of file when ");
            self.print_cmd_chr(Cmd::IF_TEST, cur_if as u32);
            if if_limit == codes::FI_CODE as u8 {
                self.print_esc("else");
            }
            self.print_if_line(if_line);
            self.print_raw(" is incomplete");
            depth -= 1;
            let e = self.cond_stack[depth];
            (cur_if, if_limit, if_line) = (e.cur_if, e.if_limit, e.if_line);
        }
        self.print_ln();
        self.nesting_warning_epilogue();
    }

    fn nesting_warning_epilogue(&mut self) {
        if self.int_par(codes::TRACING_NESTING_CODE) > 1 {
            self.show_context();
        }
        self.warning_issued();
    }

    fn input_file_reported(&self, base: &mut usize, i: usize) -> bool {
        loop {
            let level = if *base == self.input_stack.len() { &self.cur } else { &self.input_stack[*base] };
            match level {
                InputLevel::File(f) if f.index <= i => return f.name.code() > 17,
                _ if *base == 0 => return false,
                _ => *base -= 1,
            }
        }
    }

    fn group_trace(&mut self, leaving: bool) {
        self.begin_diagnostic();
        self.print_char(b'{' as u32);
        self.print_raw(if leaving { "leaving " } else { "entering " });
        self.print_group(leaving);
        self.print_char(b'}' as u32);
        self.end_diagnostic(false);
    }

    fn assign_trace(&mut self, loc: Loc, what: &str) {
        if self.int_par(codes::TRACING_ASSIGNS_CODE) > 0 {
            self.segments.traces_assignment();
            self.restore_trace(loc, what);
        }
    }

    fn restore_trace(&mut self, loc: Loc, what: &str) {
        self.begin_diagnostic();
        self.print_char(b'{' as u32);
        self.print_raw(what);
        self.print_char(b' ' as u32);
        self.show_eqtb(loc);
        self.print_char(b'}' as u32);
        self.end_diagnostic(false);
    }

    pub fn define<T: Val>(&mut self, loc: Loc, v: T, global: bool)
    where
        Slots: Slot<T>,
    {
        if global {
            self.assign_trace(loc, "globally changing");
            self.st.write(loc, v, LEVEL_ONE);
            self.assign_trace(loc, "into");
            if self.prov.enabled {
                self.note_assignment(loc, LEVEL_ONE);
            }
            return;
        }
        let (same, level) = self.st.compare_with(loc, &v);
        let leaves_as_is = same && self.etex_ex;
        if leaves_as_is
            || self.st.group_outlasts_segment_start(self.cur_level)
            || (self.etex_ex
                && self.prov.enabled
                && self.records_assignments_to(loc, self.cur_level)
                && v.may_be_assigned_already())
        {
            self.st.note_read(loc);
        }
        if leaves_as_is {
            self.assign_trace(loc, "reassigning");
            return;
        }
        self.assign_trace(loc, "changing");
        if level != self.cur_level && self.cur_level > LEVEL_ONE {
            let base = self.st.base_to_save(loc);
            let (old, old_level) = self.st.value_to_save(loc);
            self.save.save_old(self.cur_level, loc, old, old_level, base);
        }
        let cur_level = self.cur_level;
        self.st.write(loc, v, cur_level);
        self.assign_trace(loc, "into");
        if self.prov.enabled {
            self.note_assignment(loc, cur_level);
        }
    }

    pub fn save_for_after(&mut self, t: Token) {
        if self.cur_level > LEVEL_ONE {
            self.save.push(SaveEntry::InsertToken(t));
        }
    }

    pub fn unsave(&mut self) -> R<()> {
        if self.cur_level <= LEVEL_ONE {
            return Err(self.confusion("curlevel"));
        }
        let outlasts_start = self.st.group_outlasts_segment_start(self.cur_level);
        self.cur_level -= 1;
        self.st.group_ended(self.cur_level);
        if self.prov.enabled {
            self.note_group(false);
        }
        let mut after: Vec<Token> = Vec::new();
        loop {
            let e = self.save.pop().expect("save stack holds a boundary for every open group");
            match e {
                SaveEntry::Boundary { group, boundary, .. } => {
                    if !self.etex_ex {
                        let t = self.cur_tok;
                        for tok in after.drain(..) {
                            self.cur_tok = tok;
                            self.back_input()?;
                        }
                        self.cur_tok = t;
                    } else if !after.is_empty() {
                        after.reverse();
                        self.back_input_list(after)?;
                    }
                    self.save.push(e);
                    if self.int_par(codes::TRACING_GROUPS_CODE) > 0 {
                        self.group_trace(true);
                    }
                    if self.grp_stack[self.in_open] == self.cur_boundary {
                        self.group_warning();
                    }
                    self.save.pop();
                    self.cur_group = group as u32;
                    self.cur_boundary = boundary;
                    return Ok(());
                }
                SaveEntry::InsertToken(t) => after.push(t),
                SaveEntry::Int(_) => {}
                SaveEntry::Restore { loc, old, level, base } => {
                    self.restore_saved(loc, old, level, base, outlasts_start)
                }
                SaveEntry::RestoreSa { chain, level } => {
                    let restored = std::mem::replace(&mut self.save.sa_chain, chain);
                    self.save.sa_level = level;
                    for s in restored.into_iter().rev() {
                        self.restore_saved(s.loc, s.old, s.level, s.base, outlasts_start);
                    }
                }
            }
        }
    }

    fn restore_saved(&mut self, loc: Loc, old: Value, level: Level, base: SavedBase, outlasts_start: bool) {
        if outlasts_start {
            self.st.note_read(loc);
        }
        let cur_level = self.st.level_when_group_ends(loc);
        let what = if cur_level == LEVEL_ONE {
            "retaining"
        } else {
            if outlasts_start && let Value::Box(Some(b)) = &old {
                self.segments.puts_box_back(loc, b);
            }
            self.st.restore_saved(loc, old, level, base);
            "restoring"
        };
        if self.int_par(codes::TRACING_RESTORES_CODE) > 0 {
            self.segments.traces_assignment();
            self.restore_trace(loc, what);
        }
        if self.prov.enabled {
            self.note_restore(loc, cur_level == LEVEL_ONE);
        }
    }

    fn back_input_list(&mut self, toks: Vec<Token>) -> R<()> {
        while matches!(&self.cur, InputLevel::Tokens(t) if t.loc >= t.toks.len() && t.kind != TokenType::V_TEMPLATE && t.kind != TokenType::OUTPUT)
            || matches!(&self.cur, InputLevel::Backed { read: true, .. })
        {
            self.end_token_list()?;
        }
        for t in &toks {
            if !t.is_cs() {
                match t.cmd() {
                    Cmd::LEFT_BRACE => self.align_state -= 1,
                    Cmd::RIGHT_BRACE => self.align_state += 1,
                    _ => {}
                }
            }
        }
        if toks.len() == 1 {
            return self.push_input(InputLevel::Backed { tok: toks[0], read: false });
        }
        let param_start = self.param_stack.len();
        self.push_input(InputLevel::Tokens(TokLevel {
            toks: toks.into(),
            loc: 0,
            kind: TokenType::BACKED_UP,
            name: None,
            param_start,
        }))
    }

    pub fn show_eqtb(&mut self, loc: Loc) {
        match loc {
            Loc::Meaning(cs) => {
                self.sprint_cs(cs);
                self.print_char(b'=' as u32);
                let m = self.st.eqtb.meaning(cs).clone();
                match &m {
                    Meaning::Macro(mac) => {
                        self.note_macro_body_read(mac);
                        self.print_macro_prefix(mac);
                        self.print_raw("macro");
                        self.print_char(b':' as u32);
                        let body = mac.toks.clone();
                        self.show_token_list(&body, None, 32);
                    }
                    Meaning::Simple(c, v) => self.print_cmd_chr(*c, *v),
                }
            }
            Loc::GluePar(i) => {
                let cmd = if (i as u32) < codes::THIN_MU_SKIP_CODE { Cmd::ASSIGN_GLUE } else { Cmd::ASSIGN_MU_GLUE };
                self.print_cmd_chr(cmd, i as u32);
                self.print_char(b'=' as u32);
                let g = self.st.eqtb.glue(i);
                self.print_spec(&g, if (i as u32) < codes::THIN_MU_SKIP_CODE { "pt" } else { "mu" });
            }
            Loc::Skip(i) | Loc::MuSkip(i) => {
                let mu = matches!(loc, Loc::MuSkip(_));
                self.print_esc(if mu { "muskip" } else { "skip" });
                self.print_int(i as i32);
                self.print_char(b'=' as u32);
                let g = if mu { self.st.eqtb.mu_skip(i) } else { self.st.eqtb.skip(i) };
                self.print_spec(&g, if mu { "mu" } else { "pt" });
            }
            Loc::ToksPar(i) | Loc::Toks(i) => {
                if let Loc::ToksPar(_) = loc {
                    self.print_cmd_chr(Cmd::ASSIGN_TOKS, i as u32);
                } else {
                    self.print_esc("toks");
                    self.print_int(i as i32);
                }
                self.print_char(b'=' as u32);
                let t = match loc {
                    Loc::ToksPar(i) => self.st.eqtb.toks_par(i).clone(),
                    _ => self.st.eqtb.toks(i).clone(),
                };
                if let Some(t) = t {
                    self.show_token_list(&t.toks, None, 32);
                }
            }
            Loc::Box(i) => {
                self.print_esc("box");
                self.print_int(i as i32);
                self.print_char(b'=' as u32);
                if self.st.eqtb.box_register(i).is_none() {
                    self.print_raw("void");
                } else {
                    let b = self.st.eqtb.box_register(i).clone().unwrap();
                    self.show_box(&b, 0, 1);
                }
            }
            Loc::CurFont => {
                self.print_raw("current font");
                self.print_char(b'=' as u32);
                let f = self.st.eqtb.cur_font();
                self.print_font_id(f as u32);
            }
            Loc::MathFont(i) => {
                let size = (i as u32 / 16) * 16;
                self.print_size(size);
                self.print_int((i % 16) as i32);
                self.print_char(b'=' as u32);
                let f = self.st.eqtb.math_font(i);
                self.print_font_id(f as u32);
            }
            Loc::Cat(c) | Loc::Lc(c) | Loc::Uc(c) | Loc::Sf(c) | Loc::Math(c) | Loc::Del(c) => {
                let (name, v) = match loc {
                    Loc::Cat(_) => ("catcode", self.st.eqtb.cat(c)),
                    Loc::Lc(_) => ("lccode", self.st.eqtb.lc(c)),
                    Loc::Uc(_) => ("uccode", self.st.eqtb.uc(c)),
                    Loc::Sf(_) => ("sfcode", self.st.eqtb.sf(c)),
                    Loc::Math(_) => ("mathcode", self.st.eqtb.math(c)),
                    _ => ("delcode", self.st.eqtb.del(c)),
                };
                self.print_esc(name);
                self.print_int(c as i32);
                self.print_char(b'=' as u32);
                self.print_int(v);
            }
            Loc::IntPar(i) => {
                self.print_cmd_chr(Cmd::ASSIGN_INT, i as u32);
                self.print_char(b'=' as u32);
                self.print_int(self.st.eqtb.int(i));
            }
            Loc::Count(i) => {
                self.print_cmd_chr(Cmd::ASSIGN_INT, REGISTER_FLAG | i as u32);
                self.print_char(b'=' as u32);
                self.print_int(self.st.eqtb.count(i));
            }
            Loc::DimenPar(i) => {
                self.print_cmd_chr(Cmd::ASSIGN_DIMEN, i as u32);
                self.print_char(b'=' as u32);
                self.print_scaled(self.st.eqtb.dimen(i));
                self.print_raw("pt");
            }
            Loc::Dimen(i) => {
                self.print_cmd_chr(Cmd::ASSIGN_DIMEN, REGISTER_FLAG | i as u32);
                self.print_char(b'=' as u32);
                self.print_scaled(self.st.eqtb.dimen_register(i));
                self.print_raw("pt");
            }
            Loc::FontDimen(..)
            | Loc::FontParams(_)
            | Loc::HyphenChar(_)
            | Loc::SkewChar(_)
            | Loc::FontIdText(_)
            | Loc::FontExpansion(..)
            | Loc::FontCharCode(..) => {}
            Loc::ParShape | Loc::EtexPen(_) => {
                let (chr, shape) = match loc {
                    Loc::ParShape => (codes::PAR_SHAPE_LOC, self.st.eqtb.par_shape().clone()),
                    Loc::EtexPen(i) => {
                        (codes::INTER_LINE_PENALTIES_LOC + i as u32, self.st.eqtb.etex_penalties(i).clone())
                    }
                    _ => unreachable!(),
                };
                self.print_cmd_chr(Cmd::SET_SHAPE, chr);
                self.print_char(b'=' as u32);
                match shape {
                    None => self.print_char(b'0' as u32),
                    Some(s) if matches!(loc, Loc::ParShape) => self.print_int((s.0.len() / 2) as i32),
                    Some(s) => {
                        self.print_int(s.0[0]);
                        self.print_char(b' ' as u32);
                        self.print_int(s.0.get(1).copied().unwrap_or(0));
                        if s.0[0] > 1 {
                            self.print_esc("ETC.");
                        }
                    }
                }
            }
        }
    }

    pub fn print_font_id(&mut self, f: u32) {
        let id = self.font_id_text(f as usize);
        self.print_esc(&id);
    }
}
