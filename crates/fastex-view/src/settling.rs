//! When a document is built again although nobody has edited it: a build reads files
//! that an earlier one wrote, such as `.aux` and `.toc` files, so it is repeated until
//! the files the next build would read stay the same.

use std::path::Path;

/// How often a document is built without an edit before it is taken never to settle.
const MOST_BUILDS_TO_SETTLE: u32 = 8;

/// The same after a document has been given up on, so that typing in it does not start
/// all those builds again: enough for a new reference to be resolved.
const MOST_BUILDS_ONCE_GIVEN_UP: u32 = 2;

/// Whether one root document is to be built again without an edit.
#[derive(Debug, Default)]
pub struct Settling {
    generation: u64,
    /// The builds of this generation that were not interrupted.
    builds: u32,
    /// The last build ran to its end, so that another can improve on it.
    complete: bool,
    files_changed: bool,
    bibliography_changed: bool,
    given_up: bool,
    warned: bool,
}

impl Settling {
    /// Takes note of a build of the sources numbered `generation`, with whether the next
    /// one would read the same files; `None` stands for a build that ended early.
    pub fn built(&mut self, generation: u64, settled: Option<bool>) {
        if self.generation != generation {
            self.generation = generation;
            self.builds = 0;
        }
        self.builds += 1;
        self.complete = settled.is_some();
        if let Some(settled) = settled {
            self.files_changed = !settled;
            self.bibliography_changed = false;
            self.given_up = !settled && (self.given_up || self.builds >= MOST_BUILDS_TO_SETTLE);
        }
    }

    /// Takes note that a bibliography made since the last build would change the next one.
    pub fn bibliography_changed(&mut self) {
        self.bibliography_changed = true;
    }

    /// Whether the last build read the files that it would leave for the next one.
    pub fn is_settled(&self) -> bool {
        self.complete && !self.files_changed && !self.bibliography_changed
    }

    /// Whether another build of the same sources would show more.
    pub fn wants_another_build(&self) -> bool {
        let files_allow = if self.given_up { MOST_BUILDS_ONCE_GIVEN_UP } else { MOST_BUILDS_TO_SETTLE };
        self.complete
            && (self.files_changed && self.builds < files_allow
                || self.bibliography_changed && self.builds < MOST_BUILDS_TO_SETTLE)
    }

    /// The warning that the root document `main` never settles, once it is given up on
    /// for the first time.
    pub fn warning(&mut self, main: &Path) -> Option<String> {
        if !self.given_up || std::mem::replace(&mut self.warned, true) {
            return None;
        }
        Some(format!(
            "fastex: {} does not settle: after {MOST_BUILDS_TO_SETTLE} builds, each still changes the files the next one reads",
            main.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builds_wanted(settling: &mut Settling, generation: u64, settled: impl Fn(u32) -> bool) -> u32 {
        for build in 1.. {
            settling.built(generation, Some(settled(build)));
            if !settling.wants_another_build() {
                return build;
            }
        }
        unreachable!()
    }

    #[test]
    fn builds_follow_until_the_files_stay_the_same() {
        let mut settling = Settling::default();
        assert!(!settling.wants_another_build(), "nothing was built");
        assert_eq!(builds_wanted(&mut settling, 1, |build| build == 3), 3);
        assert_eq!(builds_wanted(&mut settling, 2, |_| true), 1);
        assert_eq!(settling.warning(Path::new("main.tex")), None);
    }

    #[test]
    fn a_document_that_never_settles_is_given_up_on_until_it_does() {
        let mut settling = Settling::default();
        assert_eq!(builds_wanted(&mut settling, 1, |_| false), MOST_BUILDS_TO_SETTLE);
        assert!(settling.warning(Path::new("main.tex")).is_some_and(|w| w.contains("main.tex does not settle")));
        assert_eq!(builds_wanted(&mut settling, 2, |_| false), MOST_BUILDS_ONCE_GIVEN_UP);
        assert_eq!(settling.warning(Path::new("main.tex")), None, "one warning is enough");
        assert_eq!(builds_wanted(&mut settling, 3, |build| build == 2), 2);
        assert_eq!(builds_wanted(&mut settling, 4, |_| false), MOST_BUILDS_TO_SETTLE, "it had settled");
        assert_eq!(settling.warning(Path::new("main.tex")), None);
    }

    #[test]
    fn a_new_bibliography_is_shown_even_in_a_document_given_up_on() {
        let mut settling = Settling::default();
        settling.built(1, Some(true));
        settling.bibliography_changed();
        assert!(settling.wants_another_build());
        settling.built(1, Some(true));
        assert!(!settling.wants_another_build());
        builds_wanted(&mut settling, 2, |_| false);
        builds_wanted(&mut settling, 3, |_| false);
        settling.bibliography_changed();
        assert!(settling.wants_another_build());
        settling.built(3, Some(false));
        assert!(!settling.wants_another_build());
    }

    #[test]
    fn a_build_that_ended_early_is_not_repeated() {
        let mut settling = Settling::default();
        settling.built(1, Some(false));
        settling.built(2, None);
        settling.bibliography_changed();
        assert!(!settling.wants_another_build());
        settling.built(3, Some(false));
        assert!(settling.wants_another_build());
    }
}
