use crate::arith::MAX_DIMEN;
use crate::build::INF_PENALTY;
use crate::codes;
use crate::engine::{Engine, R};
use crate::input::{InputLevel, TokenType};
use crate::lists::{ADDITIONAL, EXACTLY};
use crate::node::*;
use crate::pack::INF_BAD;
use crate::page::{BOT_MARK, FIRST_MARK, SPLIT_BOT_MARK, TOP_MARK};
use crate::segments::Uses;
use crate::state::Loc;
use std::rc::Rc;

impl Engine {
    fn set_output_penalty(&mut self) {
        let best = self.page.best_break;
        let node =
            if best < self.page.list.len() { self.page.list.get_mut(best) } else { self.contrib_mut().first_mut() };
        let v = match node {
            Some(Node::Penalty(v)) => std::mem::replace(v, INF_PENALTY),
            _ => INF_PENALTY,
        };
        self.define(Loc::IntPar(codes::OUTPUT_PENALTY_CODE as u16), v, true);
    }

    fn fire_up_marks_init(&mut self) {
        self.page.class_marks.retain(|_, m| {
            if let Some(bot) = m[BOT_MARK].clone() {
                m[FIRST_MARK] = None;
                m[BOT_MARK] = if bot.toks.is_empty() { None } else { Some(bot) };
                m[TOP_MARK] = m[BOT_MARK].clone();
            }
            m[BOT_MARK].is_some() || m[SPLIT_BOT_MARK].is_some()
        });
        if let Some(bot) = self.cur_mark[BOT_MARK].clone() {
            self.cur_mark[TOP_MARK] = Some(bot);
            self.cur_mark[FIRST_MARK] = None;
        }
    }

    fn fire_up_marks_done(&mut self) {
        self.page.class_marks.retain(|_, m| {
            if m[TOP_MARK].is_some() && m[FIRST_MARK].is_none() {
                m[FIRST_MARK] = m[TOP_MARK].clone();
            }
            m[BOT_MARK].is_some() || m[SPLIT_BOT_MARK].is_some()
        });
        if self.cur_mark[TOP_MARK].is_some() && self.cur_mark[FIRST_MARK].is_none() {
            self.cur_mark[FIRST_MARK] = self.cur_mark[TOP_MARK].clone();
        }
    }

    fn page_mark(&mut self, m: &MarkNode) {
        if m.class != 0 {
            let set = self.page.class_marks.entry(m.class).or_default();
            if set[FIRST_MARK].is_none() {
                set[FIRST_MARK] = Some(m.toks.clone());
            }
            set[BOT_MARK] = Some(m.toks.clone());
        } else {
            if self.cur_mark[FIRST_MARK].is_none() {
                self.cur_mark[FIRST_MARK] = Some(m.toks.clone());
            }
            self.cur_mark[BOT_MARK] = Some(m.toks.clone());
        }
    }

    pub fn fire_up(&mut self) -> R<()> {
        self.page_is_shipped();
        self.set_output_penalty();
        self.fire_up_marks_init();
        let page_len = self.page.list.len();
        let best = self.page.best_break.min(page_len);
        if self.st.eqtb.box_register(255).is_some() {
            self.print_err("");
            self.print_esc("box");
            self.print_raw("255 is not void");
            self.help(&[
                "You shouldn't use \\box255 except in \\output routines.",
                "Proceed, and I'll discard its present contents.",
            ]);
            self.box_error(255)?;
        }
        self.insert_penalties = 0;
        let holding = self.int_par(codes::HOLDING_INSERTS_CODE) > 0;
        let mut queues: Vec<Option<Vec<Node>>> = vec![None; self.page.ins.len()];
        if !holding {
            for (k, r) in self.page.ins.clone().iter().enumerate() {
                if r.best_ins_ptr.is_some() {
                    let n = r.number as usize;
                    self.ensure_vbox(n)?;
                    let list = match self.st.eqtb.box_register(n) {
                        None => {
                            self.change_box(n as i32, Some(Rc::new(BoxNode::null_box())));
                            Vec::new()
                        }
                        Some(b) => b.list.clone(),
                    };
                    queues[k] = Some(list);
                }
            }
        }
        let mut page = std::mem::take(&mut self.page.list);
        let rest = page.split_off(best);
        let mut kept: Vec<Node> = Vec::with_capacity(page.len());
        let mut held: Vec<Node> = Vec::new();
        for (idx, p) in page.into_iter().enumerate() {
            match p {
                Node::Ins(mut ins) => {
                    if holding {
                        kept.push(Node::Ins(ins));
                        continue;
                    }
                    let k = self
                        .page
                        .ins
                        .iter()
                        .position(|r| r.number == ins.number)
                        .expect("every insertion on the page has a page-insertion record");
                    let mut wait = self.page.ins[k].best_ins_ptr.is_none();
                    if !wait {
                        let r = self.page.ins[k].clone();
                        let queue =
                            queues[k].as_mut().expect("insertion boxes with a best insertion are prepared as queues");
                        if r.best_ins_ptr == Some(idx) {
                            if r.split_up
                                && r.broken_ins == idx
                                && let Some(bp) = r.broken_ptr
                            {
                                let insm = Rc::make_mut(&mut ins);
                                let remainder = insm.list.split_off(bp);
                                queue.append(&mut insm.list);
                                let split_top = insm.split_top;
                                insm.list = self.prune_page_top(remainder, false, split_top)?;
                                if !insm.list.is_empty() {
                                    let b = self.vpack(insm.list.clone(), 0, ADDITIONAL)?;
                                    insm.height = b.height + b.depth;
                                    wait = true;
                                }
                            } else {
                                queue.extend(ins.list.iter().cloned());
                            }
                            self.page.ins[k].best_ins_ptr = None;
                            let list = queues[k].take().expect("the queue exists until its box is packaged");
                            let b = self.vpack(list, 0, ADDITIONAL)?;
                            self.change_box(r.number as i32, Some(Rc::new(b)));
                        } else {
                            queue.extend(ins.list.iter().cloned());
                        }
                    }
                    if wait {
                        held.push(Node::Ins(ins));
                        self.insert_penalties += 1;
                    }
                }
                Node::Mark(m) => {
                    self.page_mark(&m);
                    kept.push(Node::Mark(m));
                }
                p => kept.push(p),
            }
        }
        if !rest.is_empty() {
            self.contrib_mut().splice(0..0, rest);
        }
        let (vbadness, vfuzz) = (self.int_par(codes::VBADNESS_CODE), self.st.eqtb.dimen(codes::VFUZZ_CODE));
        let (lb, lf) = (self.st.eqtb.int_level(codes::VBADNESS_CODE), self.st.eqtb.dimen_level(codes::VFUZZ_CODE));
        self.st.write(Loc::IntPar(codes::VBADNESS_CODE as u16), INF_BAD, lb);
        self.st.write(Loc::DimenPar(codes::VFUZZ_CODE as u16), MAX_DIMEN, lf);
        let (best_size, max_depth) = (self.page.best_size, self.page.max_depth);
        let b = self.vpackage(kept, best_size, EXACTLY, max_depth);
        self.st.write(Loc::IntPar(codes::VBADNESS_CODE as u16), vbadness, lb);
        self.st.write(Loc::DimenPar(codes::VFUZZ_CODE as u16), vfuzz, lf);
        let b = b?;
        self.change_box(255, Some(Rc::new(b)));
        self.start_new_page();
        self.page.list = held;
        self.page.ins.clear();
        self.fire_up_marks_done();
        if self.st.eqtb.toks_par(codes::OUTPUT_ROUTINE_LOC).is_some() {
            if self.dead_cycles >= self.int_par(codes::MAX_DEAD_CYCLES_CODE) {
                self.print_err("Output loop---");
                self.print_int(self.dead_cycles);
                self.print_raw(" consecutive dead cycles");
                self.help(&[
                    "I've concluded that your \\output is awry; it never does a",
                    "\\shipout, so I'm shipping \\box255 out myself. Next time",
                    "increase \\maxdeadcycles if you want me to be more patient!",
                ]);
                self.error()?;
            } else {
                return self.start_output_routine();
            }
        }
        if !self.page.list.is_empty() {
            let held = std::mem::take(&mut self.page.list);
            self.contrib_mut().splice(0..0, held);
        }
        self.lists.page_discards.clear();
        let b = self.st.eqtb.box_register(255).clone();
        if let Some(b) = b {
            self.ship_out(b)?;
        }
        self.change_box(255, None);
        Ok(())
    }

    fn start_output_routine(&mut self) -> R<()> {
        self.output_active = true;
        self.dead_cycles += 1;
        self.push_nest()?;
        self.mode = -(codes::VMODE as i32);
        self.prev_depth = self.st.eqtb.dimen(codes::PDF_IGNORED_DIMEN_CODE);
        self.lists.mode_line = -self.line;
        let routine = self
            .st
            .eqtb
            .toks_par(codes::OUTPUT_ROUTINE_LOC)
            .clone()
            .expect("the output routine is only started when it is non-empty");
        self.begin_toks_param(&routine, TokenType::OUTPUT)?;
        self.new_save_level(codes::OUTPUT_GROUP)?;
        self.normal_paragraph();
        self.scan_left_brace()
    }

    fn backed_up_list_ended(&self) -> bool {
        match &self.cur {
            InputLevel::Tokens(t) => t.loc >= t.toks.len() && t.kind == TokenType::BACKED_UP,
            InputLevel::Backed { read, .. } => *read,
            InputLevel::File(_) => false,
        }
    }

    fn output_text_ended(&self) -> bool {
        matches!(&self.cur, InputLevel::Tokens(t) if t.loc >= t.toks.len() && t.kind == TokenType::OUTPUT)
    }

    fn token_list_ended(&self) -> bool {
        match &self.cur {
            InputLevel::Tokens(t) => t.loc >= t.toks.len(),
            InputLevel::Backed { read, .. } => *read,
            InputLevel::File(_) => false,
        }
    }

    pub fn resume_page_builder(&mut self) -> R<()> {
        while self.backed_up_list_ended() {
            self.end_token_list()?;
        }
        if !self.output_text_ended() {
            self.print_err("Unbalanced output routine");
            self.help(&[
                "Your sneaky output routine has problematic {'s and/or }'s.",
                "I can't handle that very well; good luck.",
            ]);
            self.error()?;
            loop {
                self.get_token()?;
                if self.token_list_ended() {
                    break;
                }
            }
        }
        self.page.output_can_end = true;
        let ended = self.end_token_list();
        self.page.output_can_end = false;
        ended?;
        self.end_graf()?;
        self.unsave()?;
        self.output_active = false;
        self.insert_penalties = 0;
        if self.st.eqtb.box_register(255).is_some() {
            self.print_err("Output routine didn't use all of ");
            self.print_esc("box");
            self.print_int(255);
            self.help(&[
                "Your \\output commands should empty \\box255,",
                "e.g., by saying `\\shipout\\box255'.",
                "Proceed; I'll discard its present contents.",
            ]);
            self.box_error(255)?;
        }
        let made = std::mem::take(&mut self.cur_list);
        self.page.list.extend(made);
        if !self.page.list.is_empty() {
            let page = std::mem::take(&mut self.page.list);
            let contrib = &mut self.lists.nest[0].list;
            contrib.splice(0..0, page);
        }
        self.lists.page_discards.clear();
        self.pop_nest();
        self.build_page()
    }

    pub fn its_all_over(&mut self) -> R<bool> {
        if !self.privileged()? {
            return Ok(false);
        }
        self.segments.uses(Uses::OUTSIDE);
        if self.page.list.is_empty() && self.cur_list.is_empty() && self.dead_cycles == 0 {
            return Ok(true);
        }
        self.back_input()?;
        let mut b = BoxNode::null_box();
        b.width = self.st.eqtb.dimen(codes::HSIZE_CODE);
        b.rehash();
        self.cur_list.push(Node::Box(Rc::new(b)));
        self.cur_list.push(Node::Glue(GlueNode::new(crate::build::FILL_GLUE)));
        self.cur_list.push(Node::Penalty(-0o10000000000));
        self.build_page()?;
        Ok(false)
    }
}
