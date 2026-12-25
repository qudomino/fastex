//! Fonts that font expansion makes from others, and the order in which a run makes fonts.
//!
//! pdfTeX makes a stretched font when a line first needs it, and numbers all fonts in the
//! order in which it makes them. Here such a font belongs to the engine, not to the run. It
//! is found by what it is made from and keeps its number, which lies above those of the fonts
//! that a document loads. A run only notes in which order it has made its fonts, which
//! gives pdfTeX's numbers where a document can see them.
//!
//! Which stretched fonts exist can matter to a document in two cases: when the
//! `\hyphenchar` or `\skewchar` of a font changes after its first stretched font has
//! copied it, and when two fonts of the same name and size are both expanded, since pdfTeX
//! finds stretched fonts by name and then hands them from one to the other. For such fonts
//! the engine keeps the lists that pdfTeX keeps (`FontExpansionField::Listed`), as ordinary
//! values of the table of equivalents.

use crate::arith::Arith;
use crate::engine::{Engine, R};
use crate::fmtfile::{Load, Loaded, Reader, Save, Writer};
use crate::font::{FONT_MAX, FONT_MEM_SIZE, Font, LoadedFont};
use crate::hash::{Domain, H128, Stream, h3};
use crate::hz::NON_EXISTENT_PATH;
use crate::segments::Uses;
use crate::state::{FontDefaults, FontExpansionField};
use rustc_hash::FxHashMap;
use std::ops::Index;
use std::rc::Rc;

/// The number of the first stretched font. pdfTeX's own numbers end below it.
pub const FIRST_STRETCHED: usize = FONT_MAX + 1;
/// How many stretched fonts an engine can hold, whose numbers must fit into 16 bits.
const MOST_STRETCHED: usize = (1 << 16) - FIRST_STRETCHED;

const STRETCHED_FONT_KEY: u64 = 0x6578_7061_6e64_6564;
const ORDER_KEY: u64 = 0x6f72_6465_7265_6473;

/// Whether a font stays when the state goes back to one with `loaded` fonts.
pub(crate) fn outlives_restore(f: usize, loaded: usize) -> bool {
    f < loaded || f >= FIRST_STRETCHED
}

/// The metrics of fonts by number.
#[derive(Clone)]
pub struct Fonts {
    loaded: Vec<Font>,
    stretched: Vec<Font>,
}

impl Default for Fonts {
    fn default() -> Fonts {
        Fonts { loaded: vec![Font::null_font()], stretched: Vec::new() }
    }
}

impl Index<usize> for Fonts {
    type Output = Font;

    #[inline]
    fn index(&self, f: usize) -> &Font {
        self.loaded.get(f).unwrap_or_else(|| &self.stretched[f - FIRST_STRETCHED])
    }
}

impl Fonts {
    /// Those that are not stretched, by number.
    pub fn loaded(&self) -> &[Font] {
        &self.loaded
    }

    pub fn has(&self, f: usize) -> bool {
        f < self.loaded.len() || (FIRST_STRETCHED..FIRST_STRETCHED + self.stretched.len()).contains(&f)
    }

    pub(crate) fn load(&mut self, font: Font) {
        self.loaded.push(font);
    }

    pub(crate) fn loaded_mut(&mut self, f: usize) -> &mut Font {
        &mut self.loaded[f]
    }

    pub(crate) fn truncate(&mut self, loaded: usize) {
        self.loaded.truncate(loaded);
    }

    pub(crate) fn split_off(&mut self, loaded: usize) -> Vec<Font> {
        self.loaded.split_off(loaded)
    }

    pub(crate) fn extend(&mut self, fonts: Vec<Font>) {
        self.loaded.extend(fonts);
    }
}

/// A font that the run has made, by loading it or by stretching another.
#[derive(Clone, Copy)]
struct Made {
    font: u16,
    memory_before: usize,
    order: H128,
}

/// The fonts that the run has made, in pdfTeX's order.
#[derive(Clone, Default)]
pub struct FontsMade {
    made: Vec<Made>,
    /// Where each font was in `made` when it was last made, which says whether it is there now.
    places: [Vec<u32>; 2],
    /// The stretched font that a line got when it asked for a font and an amount, with the
    /// epoch of the last segment that asked.
    asked: FxHashMap<(u16, i16), (u16, u32)>,
    /// Those that the segment in progress asked for.
    asked_in_segment: Vec<u16>,
}

fn kind_and_place(f: usize) -> (usize, usize) {
    if f < FIRST_STRETCHED { (0, f) } else { (1, f - FIRST_STRETCHED) }
}

impl FontsMade {
    pub(crate) fn len(&self) -> usize {
        self.made.len()
    }

    fn place(&self, f: usize) -> Option<usize> {
        let (kind, i) = kind_and_place(f);
        let place = *self.places[kind].get(i)? as usize;
        self.made.get(place).is_some_and(|m| m.font as usize == f).then_some(place)
    }

    pub(crate) fn has(&self, f: usize) -> bool {
        self.place(f).is_some()
    }

    /// The number that pdfTeX gives the font.
    pub(crate) fn number_in_pdftex(&self, f: usize) -> usize {
        self.place(f).map_or(0, |place| place + 1)
    }

    pub(crate) fn font_numbered(&self, number: usize) -> usize {
        self.made[number - 1].font as usize
    }

    fn last(&self) -> Option<&Made> {
        self.made.last()
    }

    pub(crate) fn add(&mut self, f: usize, memory_before: usize) {
        let order = self.order_hash();
        self.put(Made { font: f as u16, memory_before, order: h3(ORDER_KEY ^ order.0, order.1, f as u64) });
    }

    fn put(&mut self, m: Made) {
        let (kind, i) = kind_and_place(m.font as usize);
        let places = &mut self.places[kind];
        if places.len() <= i {
            places.resize(i + 1, u32::MAX);
        }
        places[i] = self.made.len() as u32;
        self.made.push(m);
    }

    pub(crate) fn order_hash(&self) -> H128 {
        self.last().map_or(H128::default(), |m| m.order)
    }

    pub(crate) fn in_order(&self) -> impl Iterator<Item = usize> + '_ {
        self.made.iter().map(|m| m.font as usize)
    }

    pub(crate) fn truncate(&mut self, len: usize) {
        self.made.truncate(len);
        self.asked.clear();
    }

    pub(crate) fn split_off(&mut self, len: usize) -> FontsUnmade {
        self.asked.clear();
        FontsUnmade(self.made.split_off(len))
    }

    pub(crate) fn make_again(&mut self, fonts: FontsUnmade) {
        self.asked.clear();
        fonts.0.into_iter().for_each(|m| self.put(m));
    }

    pub(crate) fn has_asked_in_segment(&self) -> bool {
        !self.asked_in_segment.is_empty()
    }

    pub(crate) fn take_asked_in_segment(&mut self) -> Vec<u16> {
        std::mem::take(&mut self.asked_in_segment)
    }

    pub(crate) fn take_back_asked(&mut self, asked: Vec<u16>) {
        self.asked_in_segment = asked;
    }

    fn asked_for(&mut self, f: usize, e: i32, epoch: u32) -> Option<usize> {
        let (k, asked) = self.asked.get_mut(&(f as u16, e as i16))?;
        if *asked != epoch {
            *asked = epoch;
            self.asked_in_segment.push(*k);
        }
        Some(*k as usize)
    }

    fn note_asked(&mut self, f: usize, e: i32, k: usize, epoch: u32) {
        self.asked.insert((f as u16, e as i16), (k as u16, epoch));
        self.asked_in_segment.push(k as u16);
    }
}

/// The fonts that a run has loaded, and the words that they take of pdfTeX's font memory.
#[derive(Clone, Copy)]
pub(crate) struct FontsLoaded {
    count: usize,
    memory: usize,
}

/// Fonts that [`FontsMade::split_off`] removed.
pub(crate) struct FontsUnmade(Vec<Made>);

/// Whether pdfTeX would name a font stretched from one called `base` like this.
fn is_name_of_stretched(name: &str, base: &str) -> bool {
    let amount = name.strip_prefix(base).and_then(|rest| rest.strip_prefix(['+', '-']));
    amount.is_some_and(|a| !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit()))
}

impl Engine {
    /// Counts a use of a font's number in pdfTeX, or of which fonts have been made.
    pub(crate) fn font_order_is_used(&mut self) {
        self.font_order_uses += 1;
        self.segments.uses(Uses::OUTSIDE);
    }

    pub(crate) fn font_number_in_pdftex(&mut self, f: u32) -> usize {
        self.font_order_is_used();
        self.st.fonts_made.number_in_pdftex(f as usize)
    }

    pub(crate) fn is_font_made_last(&mut self, f: usize) -> bool {
        self.font_order_is_used();
        self.st.fonts_made.number_in_pdftex(f) == self.st.fonts_made.len()
    }

    pub(crate) fn font_memory_used(&self) -> usize {
        let (last, memory_before) = self.st.fonts_made.last().map_or((0, 0), |m| (m.font as usize, m.memory_before));
        memory_before + self.fonts[last].mem_words + self.params_added(last)
    }

    fn params_added(&self, f: usize) -> usize {
        self.font_param_count(f) - self.fonts[f].loaded_params
    }

    pub(crate) fn fonts_loaded(&self) -> FontsLoaded {
        let fonts = self.fonts.loaded.iter().enumerate();
        FontsLoaded {
            count: self.fonts.loaded.len(),
            memory: fonts.map(|(f, font)| font.mem_words + self.params_added(f)).sum(),
        }
    }

    /// Whether a run that loads these fonts stays within pdfTeX's limits, whichever of the
    /// engine's stretched fonts it makes.
    pub(crate) fn stretched_fonts_fit_with(&self, loaded: &FontsLoaded) -> bool {
        let stretched: usize = self.fonts.stretched.iter().map(|font| font.mem_words).sum();
        loaded.count + self.fonts.stretched.len() < FONT_MAX && loaded.memory + stretched < FONT_MEM_SIZE
    }

    /// Whether another run could need more stretched fonts than the engine can still make.
    pub(crate) fn stretched_fonts_run_out(&self) -> bool {
        self.fonts.stretched.len() + FONT_MAX > MOST_STRETCHED
    }

    /// Forgets the stretched fonts beyond those that the run has made, once no other run
    /// can be gone back to.
    pub(crate) fn forget_stretched_fonts_not_made(&mut self) {
        let end_of_made = self.st.fonts_made.in_order().max().map_or(0, |f| f + 1);
        let kept = end_of_made.saturating_sub(FIRST_STRETCHED);
        self.fonts.stretched.truncate(kept);
        self.st.truncate_stretched_fonts(kept);
        self.pdf.forget_stretched_fonts_after(kept);
    }

    pub(crate) fn check_room_for_font(&mut self, words: usize) -> R<()> {
        if self.st.fonts_made.len() + 1 >= FONT_MAX {
            return Err(self.overflow("maximum internal font number (font_max)", FONT_MAX));
        }
        if self.font_memory_used() + words >= FONT_MEM_SIZE {
            return Err(self.overflow("number of words of font memory (font_mem_size)", FONT_MEM_SIZE));
        }
        Ok(())
    }

    /// The font that stretches `f` by `e` thousandths, for a font without a list.
    pub(crate) fn stretched_font(&mut self, f: usize, e: i32) -> R<usize> {
        let epoch = self.st.epoch();
        if let Some(k) = self.st.fonts_made.asked_for(f, e, epoch) {
            return Ok(k);
        }
        let k = self.stretch(f, e, 0);
        if !self.st.fonts_made.has(k) {
            self.make_stretched_font(k)?;
        }
        self.st.fonts_made.note_asked(f, e, k, epoch);
        Ok(k)
    }

    /// Stretches a font whose list does not have the amount.
    pub(crate) fn stretch_for_list(&mut self, f: usize, e: i32) -> R<usize> {
        self.segments.uses(Uses::OUTSIDE);
        let mut copy = 0;
        let mut k = self.stretch(f, e, copy);
        while self.st.fonts_made.has(k) {
            copy += 1;
            k = self.stretch(f, e, copy);
        }
        self.make_stretched_font(k)?;
        Ok(k)
    }

    fn make_stretched_font(&mut self, k: usize) -> R<()> {
        self.check_room_for_font(self.fonts[k].mem_words)?;
        self.st.fonts_made.add(k, self.font_memory_used());
        Ok(())
    }

    /// Whether the run can load the fonts `loaded` and make those of the `stretched` ones
    /// that it does not have yet.
    pub(crate) fn has_room_for_fonts(&self, loaded: &[Rc<LoadedFont>], stretched: &[u16]) -> bool {
        if loaded.is_empty() && stretched.iter().all(|&k| self.st.fonts_made.has(k as usize)) {
            return true;
        }
        let new = stretched.iter().map(|&k| k as usize).filter(|&k| !self.st.fonts_made.has(k));
        let words = loaded.iter().map(|l| l.font.mem_words).chain(new.map(|k| self.fonts[k].mem_words));
        let (count, words) = words.fold((0, 0), |(count, sum), words| (count + 1, sum + words));
        self.st.fonts_made.len() + count < FONT_MAX && self.font_memory_used() + words < FONT_MEM_SIZE
    }

    /// Makes those of the stretched fonts that the run does not have yet, for which there
    /// must be room.
    pub(crate) fn have_stretched_fonts(&mut self, fonts: &[u16]) {
        for k in fonts.iter().map(|&k| k as usize) {
            if !self.st.fonts_made.has(k) {
                self.st.fonts_made.add(k, self.font_memory_used());
            }
        }
    }

    /// The number of the font that stretches `f` by `e` thousandths, whether or not the run
    /// has made it. If the run has made it and pdfTeX makes another, `copy` tells them apart.
    fn stretch(&mut self, f: usize, e: i32, copy: u64) -> usize {
        use FontExpansionField::*;
        let copied = FontDefaults {
            params: Rc::from([0]),
            hyphen_char: self.hyphen_char(f),
            skew_char: self.skew_char(f),
            id_text: self.font_id_text(f),
        };
        let (step, codes_of) = (self.font_expansion(f, Step), self.font_expansion(f, CodesOf));
        let loaded_params = self.font_param_count(f);
        let H128(a, b) = self.st.font_contents()[f];
        let mut made_from = Stream::new(Domain::Font);
        for x in
            [STRETCHED_FONT_KEY, f as u64, a, b, e as u64, step as u64, codes_of as u64, loaded_params as u64, copy]
        {
            made_from.push(x);
        }
        let made_from = copied.hash_with(made_from.finish());
        if let Some(k) = self.st.stretched_font(made_from) {
            return k;
        }
        let expansion = [(ExpandRatio, e), (Step, step), (AutoExpand, 1), (BaseFont, f as i32), (CodesOf, codes_of)];
        self.fonts.stretched.push(self.fonts[f].stretched_by(e, loaded_params));
        self.st.add_stretched_font(made_from, copied, &expansion)
    }

    pub(crate) fn has_list(&self, f: usize) -> bool {
        self.font_expansion(f, FontExpansionField::Listed) != 0
    }

    fn may_be_stretched(&self, f: usize) -> bool {
        self.font_expansion(f, FontExpansionField::Step) != 0
            && self.font_expansion(f, FontExpansionField::BaseFont) == 0
    }

    /// Whether pdfTeX could take a stretched form of one font for one of the other.
    fn share_stretched_fonts(&self, f: usize, g: usize) -> bool {
        let (a, b) = (&self.fonts[f], &self.fonts[g]);
        (&a.name, a.size) == (&b.name, b.size) && (a.area != NON_EXISTENT_PATH || b.area != NON_EXISTENT_PATH)
    }

    fn is_like_stretched(&self, f: usize, base: usize) -> bool {
        let (font, base) = (&self.fonts[f], &self.fonts[base]);
        font.size == base.size && is_name_of_stretched(&font.name, &base.name)
    }

    /// Begins to keep pdfTeX's lists where they matter now that `f` may be stretched.
    pub(crate) fn list_stretched_fonts_if_shared(&mut self, f: usize) {
        let others = || (1..self.fonts.loaded.len()).filter(|&g| g != f);
        let sharing: Vec<usize> =
            others().filter(|&g| self.may_be_stretched(g) && self.share_stretched_fonts(f, g)).collect();
        let like_stretched = others().any(|g| self.is_like_stretched(g, f));
        let by_files = self.font_expansion(f, FontExpansionField::AutoExpand) == 0;
        if by_files || like_stretched || !sharing.is_empty() {
            self.list_stretched_fonts(f);
        }
        sharing.into_iter().for_each(|g| self.list_stretched_fonts(g));
    }

    /// Begins to keep pdfTeX's lists where `f`, just loaded, could be found instead of a
    /// stretched font.
    pub(crate) fn list_stretched_fonts_like(&mut self, f: usize) {
        let like = (1..f).filter(|&g| self.is_like_stretched(f, g) && self.may_be_stretched(g));
        like.collect::<Vec<_>>().into_iter().for_each(|g| self.list_stretched_fonts(g));
    }

    /// Begins to keep pdfTeX's list for `f` before what its stretched fonts copy changes.
    pub(crate) fn list_stretched_fonts_before_change(&mut self, f: usize) {
        if self.may_be_stretched(f) {
            self.list_stretched_fonts(f);
        }
    }

    fn list_stretched_fonts(&mut self, f: usize) {
        if self.has_list(f) {
            return;
        }
        self.font_order_is_used();
        self.set_font_expansion(f, FontExpansionField::Listed, 1);
        let base = |k: usize| self.font_expansion(k, FontExpansionField::BaseFont) as usize;
        let stretched: Vec<usize> = self.st.fonts_made.in_order().filter(|&k| base(k) == f).collect();
        stretched.into_iter().for_each(|k| self.put_in_list(f, k));
    }

    /// Puts `k` before the fonts that have been stretched from `f` so far.
    pub(crate) fn put_in_list(&mut self, f: usize, k: usize) {
        let next = self.font_expansion(f, FontExpansionField::NextExpanded);
        self.set_font_expansion(k, FontExpansionField::NextExpanded, next);
        self.set_font_expansion(f, FontExpansionField::NextExpanded, k as i32);
    }
}

impl Font {
    fn stretched_by(&self, e: i32, params: usize) -> Font {
        let mut ar = Arith::default();
        let mut font = self.clone();
        font.name = self.name_stretched_by(e);
        font.check = [0; 4];
        font.letterspace = None;
        font.mem_words = font.width_count + font.italic_count + font.kerns.len();
        font.loaded_params = params;
        for i in &mut font.chars {
            i.width = ar.round_xn_over_d(i.width, 1000 + e, 1000);
            i.italic = ar.round_xn_over_d(i.italic, 1000 + e, 1000);
        }
        for k in &mut font.kerns {
            *k = ar.round_xn_over_d(*k, 1000 + e, 1000);
        }
        font
    }

    pub(crate) fn name_stretched_by(&self, e: i32) -> String {
        format!("{}{}{}", self.name, if e > 0 { "+" } else { "" }, e)
    }
}

crate::saved_fields!(Fonts { loaded, stretched });

impl Save for FontsMade {
    fn save(&self, w: &mut Writer) {
        w.save(&self.made.iter().map(|m| (m.font, m.memory_before)).collect::<Vec<_>>());
    }
}

impl Load for FontsMade {
    fn load(r: &mut Reader) -> Loaded<FontsMade> {
        let mut fonts = FontsMade::default();
        for (f, memory_before) in r.load::<Vec<(u16, usize)>>()? {
            fonts.add(f as usize, memory_before);
        }
        Ok(fonts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::FileSystem;

    #[test]
    fn an_engine_started_again_forgets_the_stretched_fonts_of_earlier_runs() {
        const TEXT: &str = "\\catcode`\\{=1 \\catcode`\\}=2 \\font\\f=cmr10 \\f \\pdfadjustspacing=2 \
             \\pdffontexpand\\f 30 30 1 autoexpand \\hsize=100pt \\tolerance=9999 \\parfillskip=0pt plus 1fil \
             \\setbox0=\\vbox{Several narrow lines of text that need some stretch each, whatever they say here.\\par}\\end";
        let files = || {
            let mut fs = FileSystem::new(std::env::temp_dir());
            fs.add_overlay("lines.tex".into(), TEXT.as_bytes().into());
            fs
        };
        let mut e = Engine::new(files());
        e.interaction = crate::engine::Interaction::Nonstop;
        let start = e.checkpoint();
        e.run_recorded("lines").expect("not interrupted");
        let made = e.fonts.stretched.len();
        assert!(made > 1);
        for _ in 0..2 {
            e.restart_with(&start, files()).unwrap();
            assert_eq!(e.fonts.stretched.len(), 0);
            e.run_recorded("lines").expect("not interrupted");
            assert_eq!(e.fonts.stretched.len(), made);
        }
    }
}
