use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

use memchr::{memchr, memchr_iter, memchr2};
use xxhash_rust::xxh3::xxh3_64;

use crate::path::{absolute_p, concat, normalize};

const DB_NAME_LEN: usize = "ls-R".len();
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Entry {
    name_start: u32,
    name_len: u32,
    dir: u32,
    next: u32,
}

#[derive(Clone, Copy)]
struct Slot {
    hash: u32,
    head: u32,
    tail: u32,
}

const UNCHECKED: u8 = 0;
const READABLE: u8 = 1;
const UNREADABLE: u8 = 2;

/// Every `ls-R` file of `TEXMFDBS`, indexed by base name with directories kept in file order.
/// Each entry's on-disk check is remembered, so a tree file costs one `stat` per refresh.
#[derive(Default)]
pub(crate) struct Db {
    text: Vec<u8>,
    dir_arena: Vec<u8>,
    dirs: Vec<(u32, u32)>,
    entries: Vec<Entry>,
    hashes: Vec<u64>,
    checked: Vec<AtomicU8>,
    slots: Vec<Slot>,
    mask: usize,
    pub(crate) tops: Vec<Vec<u8>>,
    aliases: HashMap<Vec<u8>, Vec<Vec<u8>>>,
}

/// One `ls-R` file: `path` is its name as kpathsea spells it, `file` where to read it.
pub(crate) struct LsR<'a> {
    pub path: &'a [u8],
    pub file: &'a Path,
}

fn line_ranges(text: &[u8], base: usize, mut each: impl FnMut(usize, usize)) {
    if memchr(b'\r', &text[base..]).is_none() {
        let mut start = base;
        for end in memchr_iter(b'\n', &text[base..]) {
            each(start, base + end);
            start = base + end + 1;
        }
        if start < text.len() {
            each(start, text.len());
        }
        return;
    }
    let mut pos = base;
    while pos < text.len() {
        let len = memchr2(b'\n', b'\r', &text[pos..]).unwrap_or(text.len() - pos);
        each(pos, pos + len);
        pos += len;
        if pos < text.len() && text[pos] == b'\r' {
            pos += 1;
            if pos < text.len() && text[pos] == b'\n' {
                pos += 1;
            }
        } else if pos < text.len() {
            pos += 1;
        }
    }
}

impl Db {
    pub(crate) fn is_enabled(&self) -> bool {
        !self.tops.is_empty()
    }

    pub(crate) fn build(files: &[LsR<'_>], warnings: &mut Vec<String>) -> Db {
        let mut db = Db::default();
        for file in files {
            if let Err(error) = db.add_file(file, warnings) {
                warnings.push(format!(
                    "kpathsea: cannot read {}: {error}",
                    file.file.display()
                ));
            }
        }
        db.index();
        db
    }

    fn add_file(&mut self, file: &LsR<'_>, warnings: &mut Vec<String>) -> std::io::Result<()> {
        let top_dir = &file.path[..file.path.len().saturating_sub(DB_NAME_LEN)];
        let base = self.text.len();
        let mut handle = std::fs::File::open(file.file)?;
        let size = handle.metadata().map_or(0, |m| m.len() as usize);
        self.text.reserve(size + 1);
        self.entries.reserve(size / 16);
        self.hashes.reserve(size / 16);
        handle.read_to_end(&mut self.text)?;
        if memchr(0, &self.text[base..]).is_some() {
            let mut kept = base;
            for i in base..self.text.len() {
                if self.text[i] != 0 {
                    self.text[kept] = self.text[i];
                    kept += 1;
                }
            }
            self.text.truncate(kept);
        }
        let mut cur_dir: Option<u32> = None;
        let mut file_count = 0usize;
        let text = &self.text;
        let dir_arena = &mut self.dir_arena;
        let dirs = &mut self.dirs;
        let entries = &mut self.entries;
        let hashes = &mut self.hashes;
        line_ranges(text, base, |line_start, line_end| {
            let line = &text[line_start..line_end];
            if line.last() == Some(&b':') && absolute_p(line, true) {
                if ignore_dir_p(line) {
                    cur_dir = None;
                } else {
                    let start = dir_arena.len() as u32;
                    if line[0] == b'.' {
                        dir_arena.extend_from_slice(top_dir);
                        dir_arena.extend_from_slice(&line[2..line.len() - 1]);
                    } else {
                        dir_arena.extend_from_slice(&line[..line.len() - 1]);
                    }
                    dir_arena.push(b'/');
                    let len = dir_arena.len() as u32 - start;
                    cur_dir = Some(dirs.len() as u32);
                    dirs.push((start, len));
                }
            } else if let Some(dir) = cur_dir
                && !line.is_empty()
                && line != b"."
                && line != b".."
            {
                entries.push(Entry {
                    name_start: line_start as u32,
                    name_len: line.len() as u32,
                    dir,
                    next: NONE,
                });
                hashes.push(xxh3_64(line));
                file_count += 1;
            }
        });
        if file_count == 0 {
            warnings.push(format!(
                "kpathsea: {}: No usable entries in ls-R",
                String::from_utf8_lossy(file.path)
            ));
        } else {
            self.tops.push(top_dir.to_vec());
        }
        Ok(())
    }

    fn entry_name(&self, e: &Entry) -> &[u8] {
        &self.text[e.name_start as usize..(e.name_start + e.name_len) as usize]
    }

    fn index(&mut self) {
        let n = self.entries.len();
        self.checked = (0..n).map(|_| AtomicU8::new(UNCHECKED)).collect();
        let capacity = (n + n / 2).next_power_of_two().max(16);
        self.mask = capacity - 1;
        self.slots = vec![
            Slot {
                hash: 0,
                head: NONE,
                tail: NONE,
            };
            capacity
        ];
        for e in 0..n {
            let h = self.hashes[e];
            let short = (h >> 32) as u32;
            let mut i = h as usize & self.mask;
            loop {
                let slot = self.slots[i];
                if slot.head == NONE {
                    self.slots[i] = Slot {
                        hash: short,
                        head: e as u32,
                        tail: e as u32,
                    };
                    break;
                }
                if slot.hash == short
                    && self.entry_name(&self.entries[slot.head as usize])
                        == self.entry_name(&self.entries[e])
                {
                    self.entries[slot.tail as usize].next = e as u32;
                    self.slots[i].tail = e as u32;
                    break;
                }
                i = (i + 1) & self.mask;
            }
        }
        self.hashes = Vec::new();
    }

    fn dirs_of<'a>(&'a self, name: &[u8]) -> impl Iterator<Item = (usize, &'a [u8])> + 'a {
        let mut current = NONE;
        if !self.slots.is_empty() {
            let h = xxh3_64(name);
            let short = (h >> 32) as u32;
            let mut i = h as usize & self.mask;
            loop {
                let slot = self.slots[i];
                if slot.head == NONE {
                    break;
                }
                if slot.hash == short && self.entry_name(&self.entries[slot.head as usize]) == name
                {
                    current = slot.head;
                    break;
                }
                i = (i + 1) & self.mask;
            }
        }
        std::iter::from_fn(move || {
            if current == NONE {
                return None;
            }
            let index = current as usize;
            let entry = self.entries[index];
            current = entry.next;
            let (start, len) = self.dirs[entry.dir as usize];
            Some((
                index,
                &self.dir_arena[start as usize..(start + len) as usize],
            ))
        })
    }

    fn readable_entry(
        &self,
        index: usize,
        db_file: &[u8],
        readable: &mut dyn FnMut(&[u8]) -> Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        if !absolute_p(db_file, false) {
            return readable(db_file);
        }
        match self.checked[index].load(Ordering::Relaxed) {
            READABLE => Some(normalize(db_file).to_vec()),
            UNREADABLE => None,
            _ => {
                let found = readable(db_file);
                let verdict = if found.is_some() {
                    READABLE
                } else {
                    UNREADABLE
                };
                self.checked[index].store(verdict, Ordering::Relaxed);
                found
            }
        }
    }

    pub(crate) fn add_aliases(&mut self, contents: &[u8]) {
        for line in split_lines(contents) {
            if line.is_empty() || line[0] == b'%' || line[0] == b'#' {
                continue;
            }
            let mut fields = line
                .split(|b| b.is_ascii_whitespace())
                .filter(|f| !f.is_empty());
            let (Some(real), Some(alias)) = (fields.next(), fields.next()) else {
                continue;
            };
            self.aliases
                .entry(alias.to_vec())
                .or_default()
                .push(real.to_vec());
        }
    }

    pub(crate) fn covers(&self, path_elt: &[u8]) -> bool {
        self.is_enabled()
            && !path_elt.is_empty()
            && self
                .tops
                .iter()
                .any(|top| !top.is_empty() && path_elt.starts_with(top))
    }

    pub(crate) fn search_list(
        &self,
        names: &[Vec<u8>],
        path_elt: &[u8],
        all: bool,
        readable: &mut dyn FnMut(&[u8]) -> Option<Vec<u8>>,
    ) -> Vec<Vec<u8>> {
        let mut ret = Vec::new();
        for full_name in names {
            if absolute_p(full_name, true) {
                continue;
            }
            let (path, name): (std::borrow::Cow<'_, [u8]>, &[u8]) =
                match full_name.iter().rposition(|&b| b == b'/') {
                    Some(slash) if slash != 0 => (
                        concat(&[path_elt, b"/", &full_name[..slash]]).into(),
                        &full_name[slash + 1..],
                    ),
                    _ => (path_elt.into(), full_name),
                };
            let mut tries: Vec<&[u8]> = vec![name];
            if let Some(reals) = self.aliases.get(name) {
                tries.extend(reals.iter().map(Vec::as_slice));
            }
            for attempt in &tries {
                for (index, dir) in self.dirs_of(attempt) {
                    let db_file = concat(&[dir, attempt]);
                    if !db_match(&db_file, &path) {
                        continue;
                    }
                    let found = self.readable_entry(index, &db_file, readable).or_else(|| {
                        tries[1..]
                            .iter()
                            .find_map(|alias| readable(&concat(&[dir, alias])))
                    });
                    if let Some(found) = found {
                        ret.push(found);
                        if !all {
                            return ret;
                        }
                    }
                }
            }
        }
        ret
    }
}

pub(crate) fn split_lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut pos = 0;
    std::iter::from_fn(move || {
        if pos >= text.len() {
            return None;
        }
        let rest = &text[pos..];
        let len = memchr2(b'\n', b'\r', rest).unwrap_or(rest.len());
        let line = &rest[..len];
        pos += len;
        if pos < text.len() && text[pos] == b'\r' {
            pos += 1;
            if pos < text.len() && text[pos] == b'\n' {
                pos += 1;
            }
        } else if pos < text.len() {
            pos += 1;
        }
        Some(line)
    })
}

fn ignore_dir_p(dirname: &[u8]) -> bool {
    (1..dirname.len()).any(|i| {
        dirname[i] == b'.'
            && dirname[i - 1] == b'/'
            && i + 1 < dirname.len()
            && dirname[i + 1] != b'/'
    })
}

/// kpathsea's `match` from db.c: does the directory part of `filename` satisfy `path_elt`,
/// where `//` in `path_elt` stands for any number of intermediate directories?
pub(crate) fn db_match(filename: &[u8], path_elt: &[u8]) -> bool {
    let at = |s: &[u8], i: usize| s.get(i).copied().unwrap_or(0);
    let mut f = 0;
    let mut p = 0;
    let mut matched = false;
    while at(filename, f) != 0 && at(path_elt, p) != 0 {
        if filename[f] == path_elt[p] {
            f += 1;
            p += 1;
            continue;
        }
        if path_elt[p] == b'/' && f > 0 && path_elt[p - 1] == b'/' {
            while at(path_elt, p) == b'/' {
                p += 1;
            }
            if at(path_elt, p) == 0 {
                matched = true;
                break;
            }
            while !matched && at(filename, f) != 0 {
                if filename[f - 1] == b'/' && filename[f] == path_elt[p] {
                    matched = db_match(&filename[f..], &path_elt[p..]);
                }
                f += 1;
            }
            break;
        }
        break;
    }
    if !matched && at(path_elt, p) == 0 {
        if at(filename, f) == b'/' {
            f += 1;
        }
        if f == 0 || filename[f - 1] == b'/' {
            while at(filename, f) != 0 && filename[f] != b'/' {
                f += 1;
            }
            matched = at(filename, f) == 0;
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_follows_kpathsea() {
        assert!(db_match(b"/t/fonts/vf/ptmr.vf", b"/t/fonts/vf"));
        assert!(db_match(b"/t/fonts/vf/ptmr.vf", b"/t/fonts/vf/"));
        assert!(!db_match(b"/t/fonts/vf/x/ptmr.vf", b"/t/fonts/vf"));
        assert!(db_match(b"/t/fonts/vf/x/ptmr.vf", b"/t/fonts/vf//"));
        assert!(db_match(b"/t/fonts/vf/x/ptmr.vf", b"/t/fonts//x"));
        assert!(db_match(b"/t/tex/latex/base/a.cls", b"/t/tex///"));
        assert!(!db_match(b"/t/vfoo.ext", b"/t/vf"));
        assert!(!db_match(b"/t//README", b"/t"));
    }

    #[test]
    fn index_keeps_ls_r_order() {
        let mut warnings = Vec::new();
        let dir = tempfile::tempdir().unwrap();
        let unix = dir.path().join("unix");
        let dos = dir.path().join("dos");
        std::fs::write(
            &unix,
            "% ls-R\n./:\nREADME\n\n./a:\nx.tex\nREADME\n\n./.git:\nx.tex\n\n/abs/b:\nx.tex\n",
        )
        .unwrap();
        std::fs::write(&dos, "./:\r\nREADME\r\n\r\n./c:\r\nx.tex\r\n").unwrap();
        let db = Db::build(
            &[
                LsR {
                    path: b"/root/ls-R",
                    file: &unix,
                },
                LsR {
                    path: b"/other/ls-R",
                    file: &dos,
                },
            ],
            &mut warnings,
        );
        let dirs: Vec<&[u8]> = db.dirs_of(b"x.tex").map(|(_, d)| d).collect();
        assert_eq!(
            dirs,
            vec![&b"/root/a/"[..], &b"/abs/b/"[..], &b"/other/c/"[..]]
        );
        let dirs: Vec<&[u8]> = db.dirs_of(b"README").map(|(_, d)| d).collect();
        assert_eq!(
            dirs,
            vec![&b"/root//"[..], &b"/root/a/"[..], &b"/other//"[..]]
        );
        assert_eq!(db.dirs_of(b"nothing").count(), 0);
        assert!(warnings.is_empty());
    }
}
