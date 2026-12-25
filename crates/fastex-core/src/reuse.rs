//! Taking over segments of the run recorded before instead of running them again. The
//! rules are in `docs/core-design.md` ("Reuse of unaffected segments").

use crate::codes;
use crate::engine::{Engine, MAX_IN_OPEN, R, ReadFile};
use crate::group::SaveStack;
use crate::hash::H128;
use crate::input::{FileLevel, FileSystem, InputLevel, Source};
use crate::nest::ListState;
use crate::node::{BoxNode, Node, Span, from_same_places, list_hash};
use crate::page::PageBuilder;
use crate::print::PrintedUpTo;
use crate::provenance::{ProvenanceLog, ProvenanceMark};
use crate::reads::{self, ReadSet};
use crate::segments::{
    self, Effect, OpenedIn, ReadStream, Segment, StreamChange, Uses, places_in_files, rests_of_lines,
};
use crate::spans::{LineShift, Spans, moved_through, moves_by_file};
use crate::state::{Glue, Level, Loc, MacroRef, Meaning, State, Value};
use crate::text::Place;
use rustc_hash::{FxHashMap, FxHashSet};
use std::ops::Range;
use std::rc::Rc;

/// The locations that differ between a run and the recorded one, each with what it holds
/// in the recorded run.
#[derive(Clone, Default)]
pub struct Differing {
    recorded: FxHashMap<Loc, (Value, Level)>,
    /// How many of them have each number of [`reads::index`].
    numbers: Vec<u16>,
    always_read: usize,
    counterparts: Counterparts,
}

/// Which macros of the recorded run have one in this run that stands for them. A document
/// can tell whether two names have the very same macro, not just an equal one: assigning
/// it to the other is then no change, and the provenance record leaves it out. So where a
/// macro of one run takes the place of one of the other it must do so everywhere, which
/// giving it the same identity ensures.
#[derive(Clone, Default)]
struct Counterparts {
    taken: FxHashSet<u64>,
    /// The epochs of the recorded run's segments passed since the restored mark.
    epochs_passed: FxHashSet<u32>,
    /// The epoch in which this run began.
    began: u32,
}

impl Counterparts {
    fn made_since_mark(&self, old: &MacroRef) -> bool {
        old.epoch().is_some_and(|e| self.epochs_passed.contains(&e))
    }

    /// Whether `new` stands for `old`, which it does from now on if both were made since
    /// the restored mark, have the same text, and are not taken.
    fn pair(&mut self, old: &MacroRef, new: &MacroRef) -> bool {
        if old.is(new) {
            self.take(old);
            return true;
        }
        let taken = |m: &MacroRef| m.identity.number().is_none_or(|n| self.taken.contains(&n));
        let both_new = self.made_since_mark(old) && new.epoch().is_some_and(|e| e >= self.began);
        if !both_new || !old.same_text(new) || taken(old) || taken(new) {
            return false;
        }
        give_identity(old, new);
        self.take(old);
        true
    }

    /// Notes that this run has `old` or its counterpart.
    fn take(&mut self, old: &MacroRef) {
        if let Some(n) = old.identity.number().filter(|_| self.made_since_mark(old)) {
            self.taken.insert(n);
        }
    }
}

fn give_identity(old: &MacroRef, new: &MacroRef) {
    if let Some(n) = old.identity.number() {
        new.identity.set(n);
    }
}

fn macro_in(value: &Value) -> Option<&MacroRef> {
    match value {
        Value::Meaning(Meaning::Macro(m)) => Some(m),
        _ => None,
    }
}

fn are_from_same_places(old: &BoxNode, new: &BoxNode, spans: &Spans) -> bool {
    from_same_places(&old.list, &new.list, &|a: Span, b: Span| spans.same_place(a, b))
}

impl Differing {
    fn count(&mut self, loc: Loc, by: i32) {
        if matches!(loc, Loc::IntPar(code) if reads::always_read(code as u32)) {
            self.always_read = self.always_read.strict_add_signed(by as isize);
        }
        let number = reads::index(loc);
        if number >= self.numbers.len() {
            self.numbers.resize(number + 1, 0);
        }
        self.numbers[number] = self.numbers[number].strict_add_signed(by as i16);
    }

    pub fn len(&self) -> usize {
        self.recorded.len()
    }

    pub fn is_empty(&self) -> bool {
        self.recorded.is_empty()
    }

    fn forget(&mut self, loc: Loc) {
        if self.recorded.remove(&loc).is_some() {
            self.count(loc, -1);
        }
    }

    /// Notes that `loc` holds `value` in the recorded run now.
    fn recorded_holds(&mut self, st: &State, spans: &Spans, loc: Loc, value: &Value, level: Level) {
        if self.agrees(st, spans, loc, value, level) {
            self.forget(loc);
        } else if self.recorded.insert(loc, (value.clone(), level)).is_none() {
            self.count(loc, 1);
        }
    }

    /// Notes that this run changed `loc`, which held `old` before.
    fn run_changed(&mut self, st: &State, spans: &Spans, loc: Loc, old: &Value, level: Level) {
        let (value, level) = self.recorded.get(&loc).cloned().unwrap_or_else(|| (old.clone(), level));
        self.recorded_holds(st, spans, loc, &value, level);
    }

    /// Whether this run holds at `loc` what the recorded run does.
    fn agrees(&mut self, st: &State, spans: &Spans, loc: Loc, value: &Value, level: Level) -> bool {
        let Some((now, level_now)) = st.held(loc) else { return false };
        level == level_now
            && match (value, &now) {
                (Value::Meaning(Meaning::Macro(old)), Value::Meaning(Meaning::Macro(new))) => {
                    self.counterparts.pair(old, new)
                }
                (Value::Box(Some(old)), Value::Box(Some(new))) => {
                    Rc::ptr_eq(old, new) || old.hash == new.hash && are_from_same_places(old, new, spans)
                }
                (old, new) => old.equal(new),
            }
    }

    fn meets(&self, reads: &ReadSet) -> bool {
        !self.is_empty()
            && (self.always_read > 0 || reads.indices().any(|i| self.numbers.get(i as usize).is_some_and(|&n| n > 0)))
    }
}

impl Progress {
    /// Before the first segment of a re-run that begins in this epoch.
    pub fn starting(epoch: u32) -> Progress {
        Progress { counterparts: Counterparts { began: epoch, ..Counterparts::default() }, ..Progress::default() }
    }
}

/// The segments of the run recorded before that come after the restored mark, with their
/// texts' latest versions, and what tells the two runs' states apart.
pub struct EarlierRun {
    segments: Vec<Segment>,
    /// Those that may be taken over.
    reusable: Vec<Option<Segment>>,
    /// The segments that start at each position of any text.
    starting_at: FxHashMap<usize, Vec<u32>>,
    /// Those that did not read on in the innermost text, by their surroundings.
    staying: FxHashMap<H128, Vec<u32>>,
    /// The segments before this one have been passed in the recorded run.
    next: usize,
    differing: Differing,
    /// What the recorded run does next with locations that differ, as far as it was asked.
    next_uses: FxHashMap<Loc, NextUse>,
    /// The edits since the recorded run, by the file number of the positions they move.
    moves: Vec<Vec<LineShift>>,
    provenance: ProvenanceLog,
    pub taken_over: usize,
    pub steps_taken_over: u64,
}

/// Where an [`EarlierRun`] was at a mark, to go on from there after an interruption.
#[derive(Clone, Default)]
pub struct Progress {
    next: usize,
    differing: FxHashMap<Loc, (Value, Level)>,
    counterparts: Counterparts,
}

impl Segment {
    /// Keeps the segment for a run that was cut off before it.
    pub(crate) fn follow_cut_off(&mut self, moves: &[Vec<LineShift>], old: &ProvenanceMark, new: &ProvenanceMark) {
        self.move_positions(moves);
        self.provenance = (self.provenance.0.rebased(old, new), self.provenance.1.rebased(old, new));
    }

    fn move_positions(&mut self, moves: &[Vec<LineShift>]) {
        self.call_sites = (moved_through(moves, self.call_sites.0), moved_through(moves, self.call_sites.1));
        for site in self.outer_call_sites.0.iter_mut().chain(&mut self.outer_call_sites.1) {
            *site = moved_through(moves, *site);
        }
        for at in self.stayed_at.iter_mut().flatten() {
            *at = moved_through(moves, *at);
        }
    }

    /// Moves the segment to where it is in the texts' latest versions, and returns it as it
    /// is there, unless it must run again.
    fn followed(&mut self, moves: &[Vec<LineShift>]) -> Option<Segment> {
        if self.effect.output || self.provenance_changed || self.effect.uses.has(Uses::OUTSIDE) {
            return None;
        }
        let mut start = Vec::with_capacity(self.start.len());
        let mut end = Vec::with_capacity(self.end.len());
        let (kept, ended) = self.start.split_at(self.texts_kept);
        for ((from, to), stayed_at) in kept.iter().zip(&*self.end).zip(&self.stayed_at) {
            let (from, to) = match stayed_at {
                Some(_) => (from.clone(), to.clone()),
                None => from.moved_with(to)?,
            };
            start.push(from);
            end.push(to);
        }
        for from in ended {
            start.push(from.moved_with(&from.end_of_text())?.0);
        }
        for to in &self.end[self.texts_kept..] {
            end.push(to.start_of_text().moved_with(to)?.1);
        }
        (self.start, self.end) = (start.into(), end.into());
        let mut followed = self.clone();
        followed.move_positions(moves);
        Some(followed)
    }
}

impl EarlierRun {
    /// The run that `segments`, its segments after the restored mark, and `provenance`
    /// record, where `edits` have changed its texts since.
    pub fn new(
        fs: &FileSystem,
        mut segments: Vec<Segment>,
        edits: Range<usize>,
        provenance: &ProvenanceLog,
        files: &[Rc<str>],
        progress: Progress,
    ) -> EarlierRun {
        let moves = moves_by_file(files, &fs.edits()[edits]);
        let reusable: Vec<Option<Segment>> = segments.iter_mut().map(|s| s.followed(&moves)).collect();
        let mut starting_at: FxHashMap<usize, Vec<u32>> = FxHashMap::default();
        let mut staying: FxHashMap<H128, Vec<u32>> = FxHashMap::default();
        for (i, s) in reusable.iter().enumerate().skip(progress.next) {
            let Some(s) = s else { continue };
            if s.stays_in_innermost() {
                staying.entry(s.effect.surroundings).or_default().push(i as u32);
            } else if let Some(place) = s.start.last() {
                starting_at.entry(place.pos()).or_default().push(i as u32);
            }
        }
        let mut differing = Differing { counterparts: progress.counterparts, ..Differing::default() };
        for (loc, held) in progress.differing {
            differing.recorded.insert(loc, held);
            differing.count(loc, 1);
        }
        EarlierRun {
            segments,
            reusable,
            starting_at,
            staying,
            next: progress.next,
            differing,
            next_uses: FxHashMap::default(),
            moves,
            provenance: provenance.clone(),
            taken_over: 0,
            steps_taken_over: 0,
        }
    }

    pub(crate) fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// Gives back the segments of the recorded run.
    pub(crate) fn into_segments(self) -> Vec<Segment> {
        self.segments
    }

    pub fn progress(&self) -> Progress {
        Progress {
            next: self.next,
            differing: self.differing.recorded.clone(),
            counterparts: self.differing.counterparts.clone(),
        }
    }

    /// Notes what this run has changed in the segment that is ending.
    pub(crate) fn note_changes(&mut self, st: &State, spans: &Spans) {
        for (loc, old, level) in st.changed_in_segment() {
            self.differing.run_changed(st, spans, loc, old, level);
        }
    }

    /// Moves on in the recorded run to its segment `to`. Returns whether it is there now,
    /// which it is not if it had come further.
    pub(crate) fn pass(&mut self, st: &State, spans: &Spans, to: usize) -> bool {
        if to < self.next {
            return false;
        }
        let mut last_writes = FxHashMap::default();
        for effect in self.segments[self.next..to].iter().map(|s| &*s.effect) {
            self.differing.counterparts.epochs_passed.extend(effect.epochs.clone());
            last_writes.extend(effect.writes.iter().enumerate().map(|(i, w)| (w.loc, (effect, i))));
        }
        let mut last_writes: Vec<_> = last_writes.into_values().map(|(e, i)| &e.writes[i]).collect();
        last_writes.sort_unstable_by_key(|w| w.loc.key());
        for w in last_writes {
            self.differing.recorded_holds(st, spans, w.loc, &w.value, w.level);
        }
        self.next = to;
        true
    }

    /// For each location that differs, what it changes in the hash of the recorded run's
    /// table of equivalents where that has been passed.
    pub(crate) fn hash_changes<'a>(&'a self, st: &'a State) -> impl Iterator<Item = (Loc, H128)> + 'a {
        let differing = self.differing.recorded.iter();
        differing.map(|(&loc, (then, level))| (loc, st.hash_change(loc, then, *level)))
    }

    /// Whether the recorded run, from its segment `from` on, reads no location that differs
    /// before writing it. It may read one that differs only by a line number if it has no
    /// use for line numbers then.
    pub(crate) fn leaves_unread(
        &mut self,
        st: &State,
        from: usize,
        last_readers: &LastReaders,
        uses_line_numbers: bool,
    ) -> bool {
        let differs_by_line_number = |loc: Loc, then: &Value, level: Level| {
            let Some((now, level_now)) = st.held(loc) else { return false };
            let (Some(then), Some(now)) = (macro_in(then), macro_in(&now)) else { return false };
            level == level_now && then.differs_by_line_number(now)
        };
        let differing = self.differing.recorded.iter();
        let locations: Vec<Loc> = differing
            .filter(|&(&loc, (then, level))| uses_line_numbers || !differs_by_line_number(loc, then, *level))
            .map(|(&loc, _)| loc)
            .collect();
        let Some(first) = self.segments.get(from) else { return true };
        let mut undecided: FxHashSet<Loc> = FxHashSet::default();
        for loc in locations {
            if matches!(loc, Loc::IntPar(code) if reads::always_read(code as u32)) {
                return false;
            }
            match self.next_uses.get(&loc) {
                Some(next) if next.segment >= from && next.reads => return false,
                Some(next) if next.segment >= from => {}
                _ if last_readers.reads_none_from(loc, first.order) => {}
                _ => _ = undecided.insert(loc),
            }
        }
        for (i, segment) in self.segments.iter().enumerate().skip(from) {
            if undecided.is_empty() {
                break;
            }
            let read: FxHashSet<u32> = undecided.iter().map(|&loc| reads::index(loc) as u32).collect();
            let read: FxHashSet<u32> = segment.reads().filter(|number| read.contains(number)).collect();
            let mut reads_one = false;
            undecided.retain(|&loc| {
                let reads = read.contains(&(reads::index(loc) as u32));
                let writes = || segment.effect.writes.iter().any(|w| w.loc == loc);
                let uses = reads || writes();
                if uses {
                    self.next_uses.insert(loc, NextUse { segment: i, reads });
                }
                reads_one |= reads;
                !uses
            });
            if reads_one {
                return false;
            }
        }
        let never_used = NextUse { segment: usize::MAX, reads: false };
        self.next_uses.extend(undecided.into_iter().map(|loc| (loc, never_used)));
        true
    }
}

/// The next segment that reads or writes a location, and whether it reads it before
/// writing it.
#[derive(Clone, Copy)]
struct NextUse {
    segment: usize,
    reads: bool,
}

/// How far apart the orders of the segments of a new run are, and of those that a re-run
/// adds, which leaves room for segments that later re-runs add between them.
const APART: u64 = 1 << 40;
const APART_WHERE_ADDED: u64 = 1 << 20;

/// For each number of a location, no less than the order of the last segment of a run that
/// reads it, or 0 if none does.
#[derive(Default)]
pub struct LastReaders {
    orders: Vec<u64>,
}

impl LastReaders {
    /// Gives `segments`, those of a whole run, their orders.
    pub(crate) fn of(segments: &mut [Segment]) -> LastReaders {
        let mut last = LastReaders::default();
        for (segment, i) in segments.iter_mut().zip(1..) {
            segment.order = i * APART;
        }
        segments.iter().for_each(|s| last.add(s));
        last
    }

    /// Follows the replacement of `removed` by the segments in `added` of `segments`.
    pub(crate) fn replace(&mut self, segments: &mut [Segment], added: Range<usize>, removed: &[Segment]) {
        let before = added.start.checked_sub(1).map_or(0, |i| segments[i].order);
        let after = segments.get(added.end).map_or(u64::MAX, |s| s.order);
        let step = ((after - before) / (added.len() as u64 + 1)).min(APART_WHERE_ADDED);
        if step == 0 {
            *self = LastReaders::of(segments);
            return;
        }
        for number in removed.iter().flat_map(Segment::reads) {
            let last = &mut self.orders[number as usize];
            if (before..after).contains(last) {
                *last = before;
            }
        }
        for (segment, i) in segments[added].iter_mut().zip(1..) {
            segment.order = before + i * step;
            self.add(segment);
        }
    }

    fn add(&mut self, segment: &Segment) {
        for number in segment.reads() {
            let number = number as usize;
            if number >= self.orders.len() {
                self.orders.resize(number + 1, 0);
            }
            self.orders[number] = self.orders[number].max(segment.order);
        }
    }

    fn reads_none_from(&self, loc: Loc, order: u64) -> bool {
        self.orders.get(reads::index(loc)).is_none_or(|&last| last < order)
    }
}

/// Gives the macros of a run that repeats the recorded `effects` the identities of those
/// that they stand for, where `st` and `save` are what the repetition has come to.
pub(crate) fn share_identities<'a>(effects: impl Iterator<Item = &'a Effect>, st: &State, save: &SaveStack) {
    let mut saved: Vec<Option<&MacroRef>> = Vec::new();
    let mut last_writes = FxHashMap::default();
    for effect in effects {
        let (first, macros) = effect.after.grouping.save.saved_macros();
        saved.resize(first, None);
        saved.extend(macros);
        last_writes.extend(effect.writes.iter().filter_map(|w| Some((w.loc, macro_in(&w.value)?))));
    }
    for (loc, old) in last_writes {
        if let Some((now, _)) = st.held(loc)
            && let Some(new) = macro_in(&now).filter(|new| old.same_text(new))
        {
            give_identity(old, new);
        }
    }
    for (old, new) in saved.into_iter().zip(save.saved_macros().1) {
        if let (Some(old), Some(new)) = (old, new)
            && old.same_text(new)
        {
            give_identity(old, new);
        }
    }
}

/// Stops the page builder before it ships a page or reports an error, while it is only
/// being tried whether a segment's material can go through it as recorded.
#[derive(Default)]
pub(crate) struct Trial {
    active: bool,
    stopped: bool,
}

impl Trial {
    #[inline]
    pub fn would_stop(&mut self) -> bool {
        self.stopped |= self.active;
        self.active
    }
}

/// What the page builder changes as long as it ships no page. The current page only grows.
struct PageBefore {
    page_len: usize,
    rest: PageBuilder,
    discards: usize,
    waiting: Vec<Node>,
    insert_penalties: i32,
    page_so_far: [i32; 8],
    last_penalty: i32,
    last_kern: i32,
    last_glue: Option<Glue>,
    last_node_type: i32,
}

/// The present state in the terms in which segments are compared.
struct Here {
    places: Vec<Place>,
    rests_of_lines: Vec<H128>,
    surroundings: H128,
    waiting: H128,
    loaded: H128,
}

fn text_files<'a>(
    input_stack: &'a mut [InputLevel],
    cur: &'a mut InputLevel,
) -> impl Iterator<Item = &'a mut FileLevel> {
    input_stack.iter_mut().chain(std::iter::once(cur)).filter_map(|level| match level {
        InputLevel::File(f) if matches!(f.source, Source::Text(_)) => Some(&mut **f),
        _ => None,
    })
}

impl Engine {
    /// Takes over the recorded run's segments from here on for as long as this run reaches
    /// states in which they do what they did then. Must be called where a segment begins.
    /// Returns whether there were any.
    pub(crate) fn take_over_segments(&mut self) -> R<bool> {
        self.segments.nothing_to_take_over();
        if !self.takes_over_segments {
            return Ok(false);
        }
        let Some(mut run) = self.segments.earlier.take() else { return Ok(false) };
        let mut provenance = 0..0;
        let mut after: Option<usize> = None;
        let mut calls_page_builder = false;
        let mut at_place = false;
        let mut must_stop = false;
        while let Some(i) = self.next_to_take_over(&mut run, after) {
            let places: Vec<Place> = places_in_files(&self.input_stack, &self.cur).map(|(place, _)| place).collect();
            let segment = run.reusable[i].as_ref().expect("a segment found to be taken over").taken_over_at(&places);
            if !self.page_builder_goes_on(&segment.effect) {
                break;
            }
            if after.is_none() {
                self.abandon_segment_just_begun();
            }
            self.apply(&mut run, &segment, &mut provenance);
            run.next = i + 1;
            after = Some(i);
            calls_page_builder = segment.effect.ends_in_call;
            if calls_page_builder {
                break;
            }
            at_place = segment.ends_at_place && self.keeps_places;
            self.paused = segment.marked && self.pause_at_paragraph_ends && self.chosen_paragraph_end();
            if at_place || self.paused {
                break;
            }
            must_stop = self.must_stop_for_host();
            if must_stop {
                break;
            }
        }
        self.append_provenance(&run, provenance);
        self.segments.earlier = Some(run);
        if must_stop {
            return Err(self.stop_for_host());
        }
        if after.is_none() {
            return Ok(false);
        }
        self.st.discard_record(self.cur_level);
        if calls_page_builder {
            self.build_page()?;
        } else {
            self.begin_segment();
            if at_place {
                self.keep_place();
            } else if !self.paused {
                self.segments.nothing_to_take_over();
            }
        }
        Ok(true)
    }

    /// The segment that starts in the present state, if this run may take it over. `after`
    /// is the segment that the run has just taken over, if any.
    fn next_to_take_over(&mut self, run: &mut EarlierRun, after: Option<usize>) -> Option<usize> {
        let here = self.here(run, after);
        let starting_here = run.starting_at.get(&here.places.last()?.pos());
        let staying = run.staying.get(&here.surroundings);
        let before = self.before();
        let reached: Vec<_> = segments::text_files(&self.input_stack, &self.cur).map(FileLevel::reached).collect();
        let outer_call_sites = self.outer_call_sites();
        let may_be_next = |i: usize| {
            let Some(s) = &run.reusable[i] else { return false };
            let e = &s.effect;
            s.starts_at(&here.places, &reached)
                && s.call_sites.0 == self.spans.call_site
                && (e.surroundings, e.waiting, e.loaded) == (here.surroundings, here.waiting, here.loaded)
                && e.rests_of_lines.iter().zip(&here.rests_of_lines).all(|(then, now)| then.is_none_or(|t| t == *now))
                && s.outer_call_sites.0[..] == outer_call_sites[s.texts_kept..]
                && e.before.looks_like(&before, e.uses)
                && self.puts_back_same_boxes(e)
        };
        let first_of = |candidates: Option<&Vec<u32>>| {
            let not_passed = candidates.map(|c| &c[c.partition_point(|&i| (i as usize) < run.next)..]);
            not_passed?.iter().map(|&i| i as usize).find(|&i| may_be_next(i))
        };
        let found = first_of(starting_here).into_iter().chain(first_of(staying)).min()?;
        run.pass(&self.st, &self.spans, found);
        let s = run.reusable[found].as_ref()?;
        let uses = s.effect.uses;
        let numbered_lines = s.effect.numbered_lines;
        let is_used = |f: &FileLevel| uses.has(Uses::LINE_NUMBERS) || numbered_lines.has(f.index);
        let mut lines = segments::text_files(&self.input_stack, &self.cur).zip(&s.effect.lines);
        let read_other_lines = lines.any(|(f, then)| f.line != *then && is_used(f));
        let other_objects = s.effect.objects.as_ref().is_some_and(|o| !self.pdf.objs.would_make_same(o));
        let depends_on_change = read_other_lines || other_objects || run.differing.meets(&s.effect.reads);
        let goes_on = !depends_on_change
            && self.has_room_for_fonts(&s.effect.fonts_loaded, &s.effect.stretched)
            && self.finds_read_streams(&s.effect.read_streams)
            && self.fs.answers_as_before(&s.effect.questions);
        goes_on.then_some(found)
    }

    /// Whether the streams for `\read` are as a segment found those that it depends on.
    fn finds_read_streams(&self, streams: &[ReadStream]) -> bool {
        streams.iter().all(|s| match (&s.before, &self.read_files[s.stream]) {
            (None, _) | (Some(None), None) => true,
            (Some(Some(then)), Some(now)) => then.path == now.path && then.place.is_in_equal_text(&now.place),
            _ => false,
        })
    }

    /// Whether the boxes that the segment put back when it ended earlier groups are also
    /// those that the groups saved in this run. The hash of the save stack does not say
    /// where in the source they come from.
    fn puts_back_same_boxes(&self, effect: &Effect) -> bool {
        effect.boxes_put_back.iter().all(|(loc, then)| {
            let mut saved = self.save.saved_boxes().filter(|(saved_at, now)| saved_at == loc && now.hash == then.hash);
            saved.all(|(_, now)| Rc::ptr_eq(then, now) || are_from_same_places(then, now, &self.spans))
        })
    }

    fn here(&mut self, run: &EarlierRun, after: Option<usize>) -> Here {
        let surroundings = match after {
            None => self.segments.surroundings_at_start(),
            Some(i) => run.segments.get(i + 1).map(|next| next.effect.surroundings),
        };
        Here {
            places: places_in_files(&self.input_stack, &self.cur).map(|(place, _)| place).collect(),
            rests_of_lines: rests_of_lines(&self.input_stack, &self.cur).map(|rest| rest.text).collect(),
            surroundings: surroundings.unwrap_or_else(|| self.surroundings_hash()),
            waiting: list_hash(&self.cur_list),
            loaded: self.loaded_hash(),
        }
    }

    /// Gives the page builder what it got from the segment, except in a last call that
    /// shipped a page. If it would now ship a page or report an error, leaves everything
    /// as it was and returns false.
    fn page_builder_goes_on(&mut self, effect: &Effect) -> bool {
        let calls = &effect.contributions[..effect.contributions.len() - usize::from(effect.ends_in_call)];
        if effect.contributions.is_empty() {
            return true;
        }
        if self.int_par(codes::TRACING_PAGES_CODE) > 0 {
            return false;
        }
        let before = self.page_before();
        let reads = self.st.reads_so_far();
        self.segments.trial = Trial { active: true, stopped: false };
        let mut failed = false;
        for added in calls {
            self.cur_list.extend(added.iter().cloned());
            let contributions = std::mem::take(&mut self.cur_list);
            failed = self.contribute_to_page(contributions).is_err() || self.segments.trial.stopped;
            if failed {
                break;
            }
        }
        self.segments.trial = Trial::default();
        let reads = self.st.take_reads_since(reads);
        if failed {
            self.put_page_back(before);
        } else {
            self.segments.page_builder_reads = reads;
        }
        !failed
    }

    fn page_before(&mut self) -> PageBefore {
        let list = std::mem::take(&mut self.page.list);
        let rest = self.page.clone();
        self.page.list = list;
        PageBefore {
            page_len: self.page.list.len(),
            rest,
            discards: self.lists.page_discards.len(),
            waiting: self.cur_list.clone(),
            insert_penalties: self.insert_penalties,
            page_so_far: self.page_so_far,
            last_penalty: self.last_penalty,
            last_kern: self.last_kern,
            last_glue: self.last_glue,
            last_node_type: self.last_node_type,
        }
    }

    fn put_page_back(&mut self, before: PageBefore) {
        let mut list = std::mem::take(&mut self.page.list);
        list.truncate(before.page_len);
        self.page = PageBuilder { list, ..before.rest };
        self.lists.page_discards.truncate(before.discards);
        self.cur_list = before.waiting;
        self.insert_penalties = before.insert_penalties;
        self.page_so_far = before.page_so_far;
        self.last_penalty = before.last_penalty;
        self.last_kern = before.last_kern;
        self.last_glue = before.last_glue;
        self.last_node_type = before.last_node_type;
    }

    /// Leaves everything but the page builder as the segment left it.
    fn apply(&mut self, run: &mut EarlierRun, segment: &Segment, provenance: &mut Range<usize>) {
        let effect = &*segment.effect;
        run.differing.counterparts.epochs_passed.extend(effect.epochs.clone());
        if !effect.fonts_loaded.is_empty() {
            effect.fonts_loaded.iter().for_each(|font| self.load_font(font));
            self.segments.loaded = None;
        }
        self.have_stretched_fonts(&effect.stretched);
        for w in &effect.writes {
            if let Some(m) = macro_in(&w.value) {
                run.differing.counterparts.take(m);
            }
            if !self.st.holds(w.loc, &w.value, w.level) {
                self.st.write_value(w.loc, w.value.clone(), w.level);
            }
            run.differing.forget(w.loc);
        }
        for m in effect.after.grouping.save.saved_macros().1.flatten() {
            run.differing.counterparts.take(m);
        }
        self.put_surroundings(segment);
        let waiting = if effect.ends_in_call {
            effect.contributions.last().expect("a segment that ends in a call made one")
        } else {
            &effect.uncalled
        };
        self.cur_list.extend(waiting.iter().cloned());
        self.spans.call_site = segment.call_sites.1;
        if effect.uses.has(Uses::SETS_BADNESS) {
            self.last_badness = effect.badness;
        }
        if effect.uses.has(Uses::WARNS) {
            self.warning_issued();
        }
        let entries = self.prov.mark().0 + provenance.len();
        if let Some(printed) = &effect.printed {
            let to = PrintedUpTo { term: self.out.term.len(), log: self.out.log.len(), entries };
            self.out.printed_lines.extend(printed.lines.iter().map(|n| n.rebased(PrintedUpTo::default(), to)));
            self.out.term.extend_from_slice(&printed.term);
            self.out.log.extend_from_slice(&printed.log);
            self.out.term_offset = printed.term_offset;
            self.out.file_offset = printed.file_offset;
        }
        if effect.splits_a_box {
            self.forget_last_split();
        }
        self.fs.log_reads_again(&effect.files_read);
        for change in &effect.stream_changes {
            match change {
                StreamChange::Opened { stream, file } => self.open_stream(*stream, file),
                StreamChange::Written { stream, text } => {
                    self.out.writes[*stream].as_mut().expect("a stream that was open then").extend_from_slice(text);
                    continue;
                }
                StreamChange::Closed { stream } => self.close_write(*stream),
            }
            self.segments.loaded = None;
        }
        for s in &effect.read_streams {
            let after = s.after.as_ref().map(|then| {
                let open = self.read_files[s.stream].as_ref().filter(|_| !s.opened).map(|now| now.place.text().clone());
                let text = open.or_else(|| self.fs.read_unlogged(&then.path)).expect("a file that has the same text");
                ReadFile { path: then.path.clone(), place: text.at(then.place.pos()) }
            });
            self.read_files[s.stream] = after;
        }
        if let Some(objects) = &effect.objects {
            self.pdf.last_link = self.pdf.objs.make_again(objects).unwrap_or(self.pdf.last_link);
            self.pdf.mem_ptr += objects.memory();
            if objects.has_raw() {
                self.pdf.last_obj = effect.last_raw_object;
            }
        }
        self.steps += effect.steps;
        self.macro_calls += effect.macro_calls;
        self.line_numbers_read += effect.line_numbers_read;
        self.paragraph_ends_seen += effect.paragraph_ends;
        self.segments.loses_identities = true;
        run.taken_over += 1;
        run.steps_taken_over += effect.steps;

        let (from, to) = (segment.provenance.0.0, segment.provenance.1.0);
        if provenance.end != from {
            self.append_provenance(run, std::mem::replace(provenance, from..from));
        }
        provenance.end = to;
        let end = self.prov.mark().0 + provenance.len();
        let entries = (ProvenanceMark(end - (to - from)), ProvenanceMark(end));
        let page_builder_reads = self.segments.take_page_builder_reads();
        self.segments.done.push(Segment { page_builder_reads, provenance: entries, marked: false, ..segment.clone() });
    }

    fn append_provenance(&mut self, run: &EarlierRun, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let start = self.prov.mark().0;
        self.prov.append(&run.provenance.record, range, &mut |p| moved_through(&run.moves, p));
        let appended = start..self.prov.mark().0;
        let mut record = std::mem::take(&mut self.prov.record);
        let lines = self.out.printed_lines.iter().rev().filter_map(|p| Some((p.message.as_ref()?, p.line)));
        let after_start = lines.take_while(|((entry, _), _)| *entry >= start);
        for ((entry, at), line) in after_start.filter(|((entry, _), _)| appended.contains(entry)) {
            self.prov.correct_message(&mut record, *entry, at.clone(), line);
        }
        self.prov.record = record;
    }

    fn put_surroundings(&mut self, segment: &Segment) {
        let effect = &*segment.effect;
        let after = &effect.after;
        let (mut cur, mut input_stack) = (after.input.cur.clone(), after.input.input_stack.clone());
        let mut innermost = 0;
        let mut lines_added = [0; MAX_IN_OPEN + 1];
        for (f, then) in text_files(&mut self.input_stack, &mut self.cur).zip(&effect.lines) {
            lines_added[f.index] = f.line - then;
        }
        let added_to = |opened: &OpenedIn, level| opened.text_of(level).map_or(0, |text| lines_added[text]);
        let live = text_files(&mut self.input_stack, &mut self.cur);
        let mut texts = text_files(&mut input_stack, &mut cur);
        for (i, (file, live)) in texts.by_ref().take(segment.texts_kept).zip(live).enumerate() {
            file.source = Source::Text(segment.end[i].clone());
            innermost = lines_added[live.index];
            file.line += innermost;
            (file.saved_line, file.outer_call_site) = (live.saved_line, live.outer_call_site);
            if effect.rests_of_lines[i].is_none() {
                std::mem::swap(&mut file.buf, &mut live.buf);
                (file.loc, file.limit, file.state) = (live.loc, live.limit, live.state);
            }
        }
        let begun = segment.end[segment.texts_kept..].iter().zip(&segment.outer_call_sites.1);
        let mut line_of_outer = innermost;
        for (file, (place, call_site)) in texts.zip(begun) {
            file.source = Source::Text(place.clone());
            file.saved_line += std::mem::take(&mut line_of_outer);
            file.outer_call_site = *call_site;
        }

        self.save.continue_with(&after.grouping.save, |entry| added_to(&effect.groups, entry));
        self.cur_level = after.grouping.cur_level;
        self.cur_group = after.grouping.cur_group;
        self.cur_boundary = after.grouping.cur_boundary;
        self.grp_stack = after.grouping.grp_stack;
        self.if_stack = after.grouping.if_stack;

        let lines_before: Vec<i32> = self.cond_stack.iter().map(|c| c.if_line).chain([self.if_line]).collect();
        self.restore_conditions(&after.conditions);
        let lines_of_conditionals = self.cond_stack.iter_mut().map(|c| &mut c.if_line).chain([&mut self.if_line]);
        for (open, line) in lines_of_conditionals.enumerate() {
            if open <= effect.conditionals.kept {
                *line = lines_before[open];
            } else {
                *line += added_to(&effect.conditionals, open - 1);
            }
        }

        self.restore_input(&after.input, cur, input_stack);
        if segment.end.len() == segment.texts_kept {
            self.line += innermost;
        }

        self.restore_scanner(&after.scanner);
        let list = std::mem::take(&mut self.cur_list);
        let (mode_line, mode_line_file) = (self.lists.mode_line, self.lists.mode_line_file);
        let sets_prev_graf = effect.uses.has(Uses::SETS_PREV_GRAF);
        let prev_graf = if sets_prev_graf { after.level.prev_graf } else { self.prev_graf };
        self.install_list_state(ListState { list, prev_graf, mode_line, mode_line_file, ..after.level.clone() });
        self.in_paragraph = after.in_paragraph;
        self.lists.reswitch = after.reswitch;
        self.error_count = after.error_count;
    }
}
