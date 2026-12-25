//! What a bibliography is made from: the commands in the `.aux` files or the `.bcf`
//! file, and the styles and databases they name, looked up as `bibtex` does with the
//! editor's buffers first.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use fastex_bib::bibtex::Options;
use fastex_kpse::{Format, Kpse};
use fastex_lsp::analysis::WrittenCommand;
use fastex_lsp::root::normalise;

use super::{Built, NamedFile, Program};

const BIBER_CONFIGURATIONS: [&str; 2] = ["biber.conf", ".biber.conf"];

/// What a file named by the document is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Style,
    Database,
    /// biber's `biber.conf`.
    Configuration,
}

impl SourceKind {
    /// `name` with the extension of its kind, unless it already has it.
    fn file_name(self, name: &str) -> String {
        let extension = match self {
            SourceKind::Style => ".bst",
            SourceKind::Database => ".bib",
            SourceKind::Configuration => ".conf",
        };
        if name.ends_with(extension) { name.to_string() } else { format!("{name}{extension}") }
    }
}

/// A file named by the document and what was found under that name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub name: String,
    pub kind: SourceKind,
    pub path: Option<PathBuf>,
    pub bytes: Option<Arc<[u8]>>,
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub main: PathBuf,
    /// The name of the top `.aux` file, or of the `.bcf` file, without its extension.
    pub name: String,
    pub program: Program,
    /// The lines BibTeX obeys, in the order it meets them, or the whole `.bcf` file.
    pub commands: Vec<u8>,
    pub sources: Vec<Source>,
    pub auxiliary: Vec<NamedFile>,
}

impl Inputs {
    /// Whether the two give the same bibliography.
    pub fn same_as(&self, other: &Inputs) -> bool {
        let of = |i: &Inputs| (i.main.clone(), i.name.clone(), i.program);
        of(self) == of(other) && self.commands == other.commands && self.sources == other.sources
    }

    /// Whether these are `earlier` but for edits to files that were as in `buffers`.
    pub fn is_edited(&self, earlier: &Inputs, buffers: &BTreeMap<PathBuf, Arc<str>>) -> bool {
        let is_edited = |now: &Source, earlier: &Source| {
            let buffer = earlier.path.as_ref().and_then(|path| buffers.get(path));
            (&now.name, now.kind, &now.path) == (&earlier.name, earlier.kind, &earlier.path)
                && buffer.map(|text| text.as_bytes()) == earlier.bytes.as_deref()
        };
        self.commands == earlier.commands
            && self.sources.len() == earlier.sources.len()
            && self.sources.iter().zip(&earlier.sources).all(|(now, earlier)| now == earlier || is_edited(now, earlier))
    }

    /// The style or database the document calls `name`.
    pub fn source(&self, name: &str, kind: SourceKind) -> Option<&Arc<[u8]>> {
        self.sources.iter().find(|s| s.kind == kind && s.name == name)?.bytes.as_ref()
    }

    /// The file on disk, or the buffer's path, behind a name in a message of BibTeX's.
    pub fn path_of(&self, name: &str) -> Option<PathBuf> {
        self.sources.iter().find(|s| s.name == name || s.kind.file_name(&s.name) == name)?.path.clone()
    }

    /// The databases found, in the order they are read. One the document wrote itself
    /// has only the name it was given.
    pub fn databases(&self) -> Vec<(PathBuf, Arc<str>)> {
        let mut found: Vec<&Source> = self.sources.iter().filter(|s| s.kind == SourceKind::Database).collect();
        if self.program == Program::Biber {
            let order = datasources(&String::from_utf8_lossy(&self.commands));
            found.sort_by_key(|s| order.iter().position(|d| d.name == s.name));
        }
        let text = |s: &Source| Some(Arc::from(String::from_utf8_lossy(s.bytes.as_deref()?).as_ref()));
        let path = |s: &Source| s.path.clone().unwrap_or_else(|| PathBuf::from(s.kind.file_name(&s.name)));
        found.into_iter().filter_map(|s| Some((path(s), text(s)?))).collect()
    }

    /// The text of a line of an `.aux` file.
    pub fn auxiliary_line(&self, name: &str, line: usize) -> Option<String> {
        let (_, bytes) = self.auxiliary.iter().find(|(n, _)| n == name)?;
        let line = bytes.split(|&b| b == b'\n').nth(line.checked_sub(1)?)?;
        Some(String::from_utf8_lossy(line).into_owned())
    }

    /// What asks for this bibliography in `written`, the files a build wrote. A file it
    /// did not write is taken as it was when the bibliography was made.
    pub fn commands_in(&self, written: &[NamedFile]) -> Asked {
        let mut asked = Asked::default();
        match self.program {
            Program::Bibtex => self.auxiliary_commands(written, format!("{}.aux", self.name), &mut asked),
            Program::Biber => {
                let name = format!("{}.bcf", self.name);
                if let Some((_, bcf)) = written.iter().rfind(|(n, _)| *n == name) {
                    control_file_commands(&name, &String::from_utf8_lossy(bcf), &mut asked);
                }
            }
        }
        asked
    }

    fn auxiliary_commands(&self, written: &[NamedFile], name: String, asked: &mut Asked) {
        if asked.seen.contains(&name) {
            return;
        }
        asked.seen.push(name.clone());
        let named = |(n, _): &&NamedFile| *n == name;
        let Some((_, aux)) = written.iter().rfind(named).or_else(|| self.auxiliary.iter().find(named)) else { return };
        for command in commands(aux) {
            if command.name == "\\@input" {
                self.auxiliary_commands(written, command.argument, asked);
            } else {
                asked.obey(&name, &command);
            }
        }
    }
}

/// The lines of the files a build wrote that ask for a bibliography.
#[derive(Default)]
pub struct Asked {
    pub citations: Vec<WrittenCommand>,
    pub naming: Vec<WrittenCommand>,
    seen: Vec<String>,
}

impl Asked {
    /// Notes what `command`, a line of the `.aux` file `file`, cites or names.
    fn obey(&mut self, file: &str, command: &Command) {
        let kind = match command.name {
            "\\citation" => &mut self.citations,
            "\\bibdata" => &mut self.naming,
            _ => return,
        };
        kind.push(WrittenCommand {
            file: file.to_string(),
            text: String::from_utf8_lossy(command.line).into_owned(),
            arguments: command.argument.split(',').map(str::to_string).collect(),
            section: 0,
        });
    }
}

/// What asks for a bibliography in `files`, whatever document wrote them.
pub fn asked_in(files: &[(String, Vec<u8>)]) -> Asked {
    let mut asked = Asked::default();
    for (name, data) in files {
        if name.ends_with(".bcf") {
            control_file_commands(name, &String::from_utf8_lossy(data), &mut asked);
        } else {
            for command in commands(data) {
                asked.obey(name, &command);
            }
        }
    }
    asked
}

fn control_file_commands(file: &str, bcf: &str, asked: &mut Asked) {
    let mut section = 0;
    for line in bcf.lines() {
        let command = line.trim_start();
        let number = ["<bcf:section number=\"", "<bcf:bibdata section=\""].iter().find_map(|s| command.strip_prefix(s));
        if let Some(number) = number.and_then(|rest| rest.split('"').next()?.parse().ok()) {
            section = number;
        }
        let kind = match command {
            _ if command.starts_with("<bcf:citekey ") => &mut asked.citations,
            _ if command.starts_with("<bcf:datasource ") => &mut asked.naming,
            _ => continue,
        };
        let Some(argument) = command.split_once('>').and_then(|(_, rest)| rest.split('<').next()) else { continue };
        let arguments = vec![unescape_xml(argument)];
        kind.push(WrittenCommand { file: file.to_string(), text: line.to_string(), arguments, section });
    }
}

/// A command `bibtex` obeys, at the start of a line of an `.aux` file.
struct Command<'a> {
    line: &'a [u8],
    name: &'a str,
    argument: String,
}

fn commands(aux: &[u8]) -> impl Iterator<Item = Command<'_>> {
    aux.split(|&b| b == b'\n').filter_map(|line| {
        let names = ["\\citation", "\\bibdata", "\\bibstyle", "\\@input"];
        let name = *names.iter().find(|n| line.starts_with(n.as_bytes()) && line.get(n.len()) == Some(&b'{'))?;
        let rest = &line[name.len() + 1..];
        let end = rest.iter().position(|&b| b == b'}')?;
        Some(Command { line, name, argument: String::from_utf8_lossy(&rest[..end]).into_owned() })
    })
}

/// The name of a file a `.bcf` file tells biber to read.
pub struct Datasource {
    /// Where the name is in the `.bcf` file.
    pub range: Range<usize>,
    pub name: String,
    /// The name is a pattern for several files.
    pub pattern: bool,
}

/// The local files a `.bcf` file names.
pub fn datasources(bcf: &str) -> Vec<Datasource> {
    let mut found = Vec::new();
    for (at, _) in bcf.match_indices("<bcf:datasource ") {
        let Some(start) = bcf[at..].find('>').map(|i| at + i + 1) else { continue };
        let Some(end) = bcf[start..].find("</bcf:datasource>").map(|i| start + i) else { continue };
        let attributes = &bcf[at..start];
        if attributes.contains("type=\"file\"") {
            let pattern = attributes.contains("glob=\"true\"");
            found.push(Datasource { range: start..end, name: unescape_xml(&bcf[start..end]), pattern });
        }
    }
    found
}

const XML_ESCAPES: [(&str, &str); 5] =
    [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")];

fn unescape_xml(text: &str) -> String {
    XML_ESCAPES.iter().fold(text.to_string(), |text, (escape, plain)| text.replace(escape, plain))
}

pub fn escape_xml(text: &str) -> String {
    XML_ESCAPES.iter().rev().fold(text.to_string(), |text, (escape, plain)| text.replace(plain, escape))
}

type Stamp = (SystemTime, u64);
type FromDisk = HashMap<PathBuf, (Stamp, Arc<[u8]>)>;
type WrittenByName = BTreeMap<String, Arc<[u8]>>;

/// Finds and reads the files bibliographies are made from.
#[derive(Default)]
pub struct Sources {
    kpse: OnceCell<Kpse>,
    disk: RefCell<FromDisk>,
    /// The latest version of each file the builds of a root document wrote.
    written: RefCell<HashMap<PathBuf, WrittenByName>>,
}

impl Sources {
    /// The bibliographies `built` asks for: one for each `.bcf` file it wrote, and one
    /// for each `.aux` file with `\bibdata`, in itself or in the files it inputs, that
    /// no other `.aux` file inputs.
    pub fn inputs(&self, built: &Built) -> Vec<Inputs> {
        let mut all = self.written.borrow_mut();
        let known = all.entry(built.main.clone()).or_default();
        known.extend(built.written.iter().cloned());
        let named = |extension: &'static str| {
            let stem =
                move |(name, bytes): &NamedFile| Some((name.strip_suffix(extension)?.to_string(), bytes.clone()));
            built.written.iter().filter_map(stem).collect::<BTreeMap<_, _>>()
        };
        let mut wanted: Vec<Inputs> =
            named(".bcf").into_iter().map(|(name, bcf)| self.for_biber(built, known, name, &bcf)).collect();
        let top = named(".aux");
        let input: BTreeSet<String> = top
            .values()
            .flat_map(|aux| commands(aux).filter(|c| c.name == "\\@input").map(|c| c.argument).collect::<Vec<_>>())
            .collect();
        for name in top.into_keys() {
            if !input.contains(&format!("{name}.aux")) && !wanted.iter().any(|w| w.name == name) {
                wanted.extend(self.for_bibtex(built, known, name));
            }
        }
        wanted
    }

    /// Drops what the builds of the root document `main` wrote.
    pub fn forget(&self, main: &Path) {
        self.written.borrow_mut().remove(main);
    }

    fn for_bibtex(&self, built: &Built, known: &WrittenByName, name: String) -> Option<Inputs> {
        let mut auxiliary = Vec::new();
        let mut obeyed = Vec::new();
        let mut named = Vec::new();
        self.gather(built, known, format!("{name}.aux"), &mut auxiliary, &mut obeyed, &mut named);
        if !named.iter().any(|(_, kind)| *kind == SourceKind::Database) {
            return None;
        }
        let sources = named.into_iter().map(|(name, kind)| self.source(built, known, name, kind)).collect();
        let (main, program) = (built.main.clone(), Program::Bibtex);
        Some(Inputs { main, name, program, commands: obeyed, sources, auxiliary })
    }

    fn gather(
        &self,
        built: &Built,
        known: &WrittenByName,
        name: String,
        auxiliary: &mut Vec<NamedFile>,
        obeyed: &mut Vec<u8>,
        named: &mut Vec<(String, SourceKind)>,
    ) {
        if auxiliary.iter().any(|(n, _)| *n == name) {
            return;
        }
        let on_disk = || {
            let output = built.output_directory.as_ref().map(|d| built.dir().join(d).join(&name));
            output.into_iter().chain([built.dir().join(&name)]).find_map(|path| self.read(&path))
        };
        let Some(aux) = known.get(&name).cloned().or_else(on_disk) else { return };
        auxiliary.push((name, aux.clone()));
        for command in commands(&aux) {
            obeyed.extend_from_slice(command.line);
            obeyed.push(b'\n');
            let kind = match command.name {
                "\\@input" => {
                    self.gather(built, known, command.argument, auxiliary, obeyed, named);
                    continue;
                }
                "\\bibstyle" => SourceKind::Style,
                "\\bibdata" => SourceKind::Database,
                _ => continue,
            };
            for name in command.argument.split(',').map(str::to_string) {
                if !named.contains(&(name.clone(), kind)) {
                    named.push((name, kind));
                }
            }
        }
    }

    fn for_biber(&self, built: &Built, known: &WrittenByName, name: String, bcf: &[u8]) -> Inputs {
        let names: BTreeSet<String> = datasources(&String::from_utf8_lossy(bcf))
            .into_iter()
            .filter(|source| !source.pattern)
            .map(|source| source.name)
            .collect();
        let configuration = BIBER_CONFIGURATIONS.iter().find(|name| built.dir().join(name).is_file());
        let sources = names
            .into_iter()
            .map(|name| self.source(built, known, name, SourceKind::Database))
            .chain(configuration.map(|name| self.source(built, known, name.to_string(), SourceKind::Configuration)))
            .collect();
        let (main, program) = (built.main.clone(), Program::Biber);
        Inputs { main, name, program, commands: bcf.to_vec(), sources, auxiliary: Vec::new() }
    }

    fn source(&self, built: &Built, known: &WrittenByName, name: String, kind: SourceKind) -> Source {
        let candidates = [kind.file_name(&name), name.clone()];
        for candidate in &candidates {
            let path = normalise(&built.dir().join(candidate));
            if let Some(text) = built.buffers.get(&path) {
                return Source { name, kind, path: Some(path), bytes: Some(text.clone().into()) };
            }
            if let Some(bytes) = known.get(candidate) {
                return Source { name, kind, path: None, bytes: Some(bytes.clone()) };
            }
        }
        let path = self.find(built.dir(), &name, kind).map(|path| normalise(&built.dir().join(path)));
        let bytes = path.as_ref().and_then(|path| match built.buffers.get(path) {
            Some(text) => Some(text.clone().into()),
            None => self.read(path),
        });
        Source { name, kind, path, bytes }
    }

    fn kpse(&self) -> &Kpse {
        self.kpse.get_or_init(|| Kpse::new("bibtex"))
    }

    /// The limits `texmf.cnf` sets for BibTeX.
    pub fn bibtex_options(&self) -> Options {
        let default = Options::default();
        let limit = |name: &str, default| self.kpse().var_value(name).and_then(|v| v.parse().ok()).unwrap_or(default);
        Options {
            max_strings: limit("max_strings", default.max_strings),
            entry_string_size: limit("ent_str_size", default.entry_string_size),
            global_string_size: limit("glob_str_size", default.global_string_size),
            max_print_line: limit("max_print_line", default.max_print_line),
            ..default
        }
    }

    fn find(&self, dir: &Path, name: &str, kind: SourceKind) -> Option<PathBuf> {
        let format = match kind {
            SourceKind::Style => Format::Bst,
            SourceKind::Database => Format::Bib,
            SourceKind::Configuration => return Some(dir.join(name)),
        };
        let kpse = self.kpse().with_current_dir(dir);
        kpse.find_must_exist(name, format).or_else(|| Some(dir.join(name)).filter(|path| path.is_file()))
    }

    fn read(&self, path: &Path) -> Option<Arc<[u8]>> {
        let metadata = std::fs::metadata(path).ok()?;
        let stamp = (metadata.modified().ok()?, metadata.len());
        let mut disk = self.disk.borrow_mut();
        if let Some((_, bytes)) = disk.get(path).filter(|(at, _)| *at == stamp) {
            return Some(bytes.clone());
        }
        let bytes: Arc<[u8]> = std::fs::read(path).ok()?.into();
        disk.insert(path.to_path_buf(), (stamp, bytes.clone()));
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built(dir: &Path, written: &[(&str, &str)], buffers: &[(&str, &str)]) -> Built {
        Built {
            main: dir.join("main.tex"),
            output_directory: Some("out".to_string()),
            buffers: buffers.iter().map(|(name, text)| (dir.join(name), Arc::from(*text))).collect(),
            written: written.iter().map(|(name, text)| (name.to_string(), Arc::from(text.as_bytes()))).collect(),
        }
    }

    fn text(source: &Source) -> Option<&str> {
        source.bytes.as_deref().map(|b| std::str::from_utf8(b).unwrap())
    }

    #[test]
    fn included_files_count_and_other_lines_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("refs.bib"), "saved").unwrap();
        let main = "\\relax\n\\@input{one.aux}\n\\citation{b}\n\\bibstyle{plain}\n\\bibdata{refs,more}\n";
        let one = "\\relax\n\\citation{a}\n\\newlabel{x}{{1}{1}}\n";
        let sources = Sources::default();
        let first = sources.inputs(&built(&root, &[("main.aux", main), ("one.aux", one)], &[("more.bib", "unsaved")]));
        assert_eq!(first.len(), 1, "one.aux is part of main.aux");
        let inputs = &first[0];
        assert_eq!((inputs.name.as_str(), inputs.program), ("main", Program::Bibtex));
        assert_eq!(
            String::from_utf8_lossy(&inputs.commands),
            "\\@input{one.aux}\n\\citation{a}\n\\citation{b}\n\\bibstyle{plain}\n\\bibdata{refs,more}\n"
        );
        let named: Vec<_> = inputs.sources.iter().map(|s| (s.name.as_str(), text(s))).collect();
        assert_eq!(named[1..], [("refs", Some("saved")), ("more", Some("unsaved"))]);
        assert_eq!(named[0].0, "plain");
        assert_eq!(inputs.path_of("refs.bib"), Some(root.join("refs.bib")));

        let moved = one.replace("{1}{1}", "{1}{2}");
        let again =
            sources.inputs(&built(&root, &[("main.aux", main), ("one.aux", &moved)], &[("more.bib", "unsaved")]));
        assert!(again[0].same_as(inputs), "a label that moved changes no bibliography");
        let edited = sources.inputs(&built(&root, &[("main.aux", main), ("one.aux", one)], &[("more.bib", "edited")]));
        assert!(!edited[0].same_as(inputs));
        let without = sources.inputs(&built(&root, &[("main.aux", main)], &[("more.bib", "unsaved")]));
        assert!(without[0].same_as(inputs), "a file not written this time keeps its last version");
    }

    #[test]
    fn databases_outside_the_document_s_directory_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("paper")).unwrap();
        std::fs::write(root.join("refs.bib"), "saved").unwrap();
        let written = [("main.aux", "\\citation{a}\n\\bibstyle{plain}\n\\bibdata{../refs}\n")];
        let inputs = &Sources::default().inputs(&built(&root.join("paper"), &written, &[]))[0];
        assert_eq!(inputs.source("../refs", SourceKind::Database).map(|b| &b[..]), Some(&b"saved"[..]));
        assert_eq!(inputs.path_of("../refs.bib"), Some(root.join("refs.bib")));
        let mut open = built(&root.join("paper"), &written, &[]);
        open.buffers.insert(root.join("refs.bib"), Arc::from("unsaved"));
        let inputs = &Sources::default().inputs(&open)[0];
        assert_eq!(inputs.source("../refs", SourceKind::Database).map(|b| &b[..]), Some(&b"unsaved"[..]));
    }

    #[test]
    fn a_control_file_asks_for_biber() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let bcf = "<x><bcf:datasource type=\"file\" datatype=\"bibtex\" glob=\"false\">a&amp;b.bib</bcf:datasource>\
                   <bcf:datasource type=\"remote\">http://x/y.bib</bcf:datasource>\
                   <bcf:datasource type=\"file\" glob=\"true\">*.bib</bcf:datasource></x>";
        let wanted = Sources::default().inputs(&built(
            &root,
            &[("main.aux", "\\relax\n"), ("main.bcf", bcf)],
            &[("a&b.bib", "unsaved")],
        ));
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted[0].program, Program::Biber);
        assert_eq!(wanted[0].sources.len(), 1);
        assert_eq!((wanted[0].sources[0].name.as_str(), text(&wanted[0].sources[0])), ("a&b.bib", Some("unsaved")));
        assert_eq!(escape_xml("a&b<c"), "a&amp;b&lt;c");
    }

    #[test]
    fn the_last_build_says_what_asks_for_a_bibliography() {
        let dir = tempfile::tempdir().unwrap();
        let main = "\\@input{one.aux}\n\\citation{b}\n\\bibstyle{plain}\n\\bibdata{refs,more}\n";
        let first = built(dir.path(), &[("main.aux", main), ("one.aux", "\\citation{a}\n")], &[]);
        let inputs = &Sources::default().inputs(&first)[0];
        let asked = |written: &[(&str, &str)]| {
            let asked = inputs.commands_in(&built(dir.path(), written, &[]).written);
            let arguments = |c: Vec<WrittenCommand>| c.into_iter().flat_map(|c| c.arguments).collect::<Vec<_>>();
            (arguments(asked.citations), arguments(asked.naming))
        };
        let of = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(asked(&[("main.aux", main)]), (of(&["a", "b"]), of(&["refs", "more"])));
        assert_eq!(asked(&[("main.aux", main), ("one.aux", "\\citation{c}\n")]).0, of(&["c", "b"]));
        assert_eq!(asked(&[("main.aux", "\\citation{b}\n")]), (of(&["b"]), Vec::new()));

        let bcf = "  <bcf:bibdata section=\"0\">\n    <bcf:datasource type=\"file\">a.bib</bcf:datasource>\n\
                   <bcf:section number=\"3\">\n    <bcf:citekey order=\"1\">x&amp;y</bcf:citekey>\n";
        let inputs = &Sources::default().inputs(&built(dir.path(), &[("main.bcf", bcf)], &[]))[0];
        let asked = inputs.commands_in(&built(dir.path(), &[("main.bcf", bcf)], &[]).written);
        let citation = &asked.citations[0];
        assert_eq!((citation.arguments[0].as_str(), citation.section), ("x&y", 3));
        assert_eq!(citation.text, "    <bcf:citekey order=\"1\">x&amp;y</bcf:citekey>");
        assert_eq!((asked.naming[0].arguments[0].as_str(), asked.naming[0].section), ("a.bib", 0));
    }

    #[test]
    fn without_databases_nothing_is_wanted() {
        let dir = tempfile::tempdir().unwrap();
        let written = [("main.aux", "\\relax\n\\citation{a}\n")];
        assert!(Sources::default().inputs(&built(dir.path(), &written, &[])).is_empty());
    }
}
