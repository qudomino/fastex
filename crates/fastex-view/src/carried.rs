//! The files that one build of a document leaves for the next, which would lie in the
//! output directory if TeX wrote them there: `.aux` and `.toc` files and whatever else
//! the document writes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use fastex_core::incremental::WrittenFile;
use fastex_core::input::FileRead;

#[derive(Clone)]
struct File {
    data: Rc<[u8]>,
    /// The run that wrote it had looked for it before and found nothing.
    was_missing: bool,
}

/// What a run read and wrote, with the names it read files by.
pub struct Run<'a> {
    pub reads: &'a [FileRead],
    /// The names under which it would have found a file, had there been one.
    pub looked_for: &'a HashSet<String>,
    pub written: &'a [WrittenFile],
    /// The name by which a file is read that was written under the one given.
    pub name_when_read: &'a dyn Fn(&str) -> String,
}

/// The files the next build of a document is given, by the names they were written under.
/// A file that a build does not write again stays, as it would on disk.
#[derive(Clone, Default)]
pub struct CarriedFiles {
    files: BTreeMap<String, File>,
    /// Files that a run writes only where it does not find them, as LaTeX's
    /// `filecontents` does. They are not carried, so that every build writes them as its
    /// sources say.
    written_if_missing: BTreeSet<String>,
}

pub fn bare(name: &str) -> &str {
    name.strip_prefix("./").unwrap_or(name)
}

pub fn same(a: &Rc<[u8]>, b: &Rc<[u8]>) -> bool {
    Rc::ptr_eq(a, b) || a[..] == b[..]
}

impl CarriedFiles {
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Rc<[u8]>)> {
        self.files.iter().map(|(name, file)| (name, &file.data))
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Takes the files of a run that was given these, and returns whether the next run
    /// would read the same as this one did.
    pub fn update(&mut self, run: Run) -> bool {
        let written: BTreeMap<&str, &Rc<[u8]>> = run.written.iter().map(|w| (w.name.as_str(), &w.data)).collect();
        let mut read = HashMap::new();
        for r in run.reads.iter().filter(|r| !r.written) {
            read.entry(bare(&r.name)).or_insert_with(|| r.bytes());
        }
        let mut settled = true;
        self.written_if_missing.retain(|name| written.contains_key(name.as_str()));
        let carried_before = self.files.len();
        self.files.retain(|name, file| {
            let found_and_not_written = file.was_missing
                && !written.contains_key(name.as_str())
                && read.contains_key(bare(&(run.name_when_read)(name)));
            if found_and_not_written {
                self.written_if_missing.insert(name.clone());
            }
            !found_and_not_written
        });
        settled &= self.files.len() == carried_before;
        for (name, data) in written {
            if self.written_if_missing.contains(name) {
                continue;
            }
            let when_read = (run.name_when_read)(name);
            let was_missing = match read.get(bare(&when_read)) {
                Some(Some(before)) => {
                    settled &= same(before, data);
                    false
                }
                Some(None) => true,
                None => !self.files.contains_key(name) && run.looked_for.contains(bare(&when_read)),
            };
            settled &= !was_missing;
            self.files.insert(name.to_string(), File { data: data.clone(), was_missing });
        }
        settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastex_core::text::Text;

    /// Runs a document that looks for the files `wanted` and then writes `written`.
    fn run(carried: &mut CarriedFiles, wanted: &[&str], written: &[(&str, &str)]) -> bool {
        let mut reads = Vec::new();
        let mut looked_for = HashSet::new();
        for name in wanted {
            match carried.iter().find(|(n, _)| n == name) {
                Some((_, data)) => reads.push(FileRead {
                    name: format!("./{name}"),
                    text: Some(Text::new(data.clone()).at(0)),
                    written: false,
                }),
                None => {
                    looked_for.insert(name.to_string());
                }
            }
        }
        let file = |(name, text): &(&str, &str)| WrittenFile {
            name: name.to_string(),
            data: Rc::from(text.as_bytes()),
            stream: None,
        };
        let written: Vec<WrittenFile> = written.iter().map(file).collect();
        let name_when_read = |name: &str| format!("./{name}");
        carried.update(Run {
            reads: &reads,
            looked_for: &looked_for,
            written: &written,
            name_when_read: &name_when_read,
        })
    }

    fn names(carried: &CarriedFiles) -> Vec<&str> {
        carried.iter().map(|(name, _)| name.as_str()).collect()
    }

    #[test]
    fn a_document_settles_once_it_reads_what_it_writes() {
        let mut carried = CarriedFiles::default();
        assert!(!run(&mut carried, &["m.aux"], &[("m.aux", "one")]));
        assert!(!run(&mut carried, &["m.aux"], &[("m.aux", "two")]));
        assert!(run(&mut carried, &["m.aux"], &[("m.aux", "two")]));
    }

    #[test]
    fn files_no_run_looks_for_do_not_count() {
        let mut carried = CarriedFiles::default();
        assert!(run(&mut carried, &[], &[("m.idx", "one")]));
        assert!(run(&mut carried, &[], &[("m.idx", "two")]));
    }

    #[test]
    fn the_last_file_written_under_a_name_counts() {
        let mut carried = CarriedFiles::default();
        run(&mut carried, &["m.aux"], &[("m.aux", "one"), ("m.aux", "two")]);
        assert!(run(&mut carried, &["m.aux"], &[("m.aux", "one"), ("m.aux", "two")]));
    }

    #[test]
    fn a_file_that_is_not_written_again_stays() {
        let mut carried = CarriedFiles::default();
        run(&mut carried, &["m.aux"], &[("m.aux", "both"), ("two.aux", "two")]);
        run(&mut carried, &["m.aux", "two.aux"], &[("m.aux", "both"), ("two.aux", "two")]);
        assert!(run(&mut carried, &["m.aux", "two.aux"], &[("m.aux", "both")]));
        assert_eq!(names(&carried), ["m.aux", "two.aux"]);
    }

    #[test]
    fn a_file_written_only_when_missing_is_written_by_every_run() {
        let mut carried = CarriedFiles::default();
        assert!(!run(&mut carried, &["refs.bib"], &[("refs.bib", "old")]));
        assert!(!run(&mut carried, &["refs.bib"], &[]), "the next run is not given the file");
        assert!(run(&mut carried, &["refs.bib"], &[("refs.bib", "old")]));
        assert!(run(&mut carried, &["refs.bib"], &[("refs.bib", "new")]));
        assert_eq!(names(&carried), [""; 0]);
        assert!(run(&mut carried, &[], &[]));
        assert!(!run(&mut carried, &["refs.bib"], &[("refs.bib", "new")]), "nothing is known of it any more");
    }
}
