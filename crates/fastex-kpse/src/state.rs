use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use crate::Format;
use crate::db::{Db, LsR, split_lines};
use crate::fs::{CaseCache, Fs};
use crate::path::{absolute_p, concat, find_suffix};
use crate::vars::{Vars, expand_default, parse_cnf, path_elements};

const DEFAULT_TEXMFCNF: &str = "{$SELFAUTOLOC,$SELFAUTOLOC/share/texmf-local/web2c,$SELFAUTOLOC/share/texmf-dist/web2c,$SELFAUTOLOC/share/texmf/web2c,$SELFAUTOLOC/texmf-local/web2c,$SELFAUTOLOC/texmf-dist/web2c,$SELFAUTOLOC/texmf/web2c,$SELFAUTODIR,$SELFAUTODIR/share/texmf-local/web2c,$SELFAUTODIR/share/texmf-dist/web2c,$SELFAUTODIR/share/texmf/web2c,$SELFAUTODIR/texmf-local/web2c,$SELFAUTODIR/texmf-dist/web2c,$SELFAUTODIR/texmf/web2c,$SELFAUTOGRANDPARENT/texmf-local/web2c,$SELFAUTOPARENT,$SELFAUTOPARENT/share/texmf-local/web2c,$SELFAUTOPARENT/share/texmf-dist/web2c,$SELFAUTOPARENT/share/texmf/web2c,$SELFAUTOPARENT/texmf-local/web2c,$SELFAUTOPARENT/texmf-dist/web2c,$SELFAUTOPARENT/texmf/web2c}";
const DEFAULT_PATH: &str = "/nonesuch";

pub(crate) struct Element {
    text: Vec<u8>,
    disk: bool,
    in_db: bool,
    dirs: OnceLock<Vec<Vec<u8>>>,
}

impl Element {
    fn parse(raw: &str, db: &Db) -> Element {
        let (disk, text) = match raw.strip_prefix("!!") {
            Some(rest) => (false, rest),
            None => (true, raw),
        };
        let text = crate::path::normalize(text.as_bytes()).to_vec();
        Element { in_db: db.covers(&text), text, disk, dirs: OnceLock::new() }
    }
}

pub(crate) struct FormatInfo {
    pub path: String,
    elements: Vec<Element>,
}

struct Source {
    path: PathBuf,
    stamp: Option<(SystemTime, u64)>,
}

impl Source {
    fn new(path: PathBuf) -> Source {
        Source { stamp: stamp(&path), path }
    }

    fn changed(&self) -> bool {
        stamp(&self.path) != self.stamp
    }
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

struct FontMap {
    aliases: HashMap<String, Vec<String>>,
    sources: Vec<Source>,
}

pub(crate) struct State {
    pub vars: Vars,
    db: Db,
    formats: Vec<FormatInfo>,
    try_std_extension_first: bool,
    casefold: bool,
    fontmap: OnceLock<FontMap>,
    case_cache: CaseCache,
    sources: Vec<Source>,
    pub warnings: Vec<String>,
    pub cnf_files: Vec<PathBuf>,
    pub db_files: Vec<PathBuf>,
}

fn to_path(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(OsString::from_vec(bytes))
}

fn init_path(vars: &Vars, default_path: &str, envs: &[&str]) -> String {
    let mut env_value: Option<String> = None;
    let mut cnf_value: Option<String> = None;
    for name in envs {
        if env_value.is_none() {
            env_value = vars.env_override(name).map(|(_, v)| v.replace(';', ":"));
        }
        if cnf_value.is_none() {
            cnf_value = vars.cnf_get(name).map(str::to_string);
        }
        if env_value.is_some() && cnf_value.is_some() {
            break;
        }
    }
    let mut path = default_path.to_string();
    if let Some(cnf) = cnf_value {
        path = expand_default(&cnf, &path);
    }
    if let Some(env) = env_value {
        path = expand_default(&env, &path);
    }
    vars.brace_expand_path(&path)
}

fn remove_dbonly(path: &str) -> String {
    path_elements(path).into_iter().map(|e| e.strip_prefix("!!").unwrap_or(e)).collect::<Vec<_>>().join(":")
}

struct Searcher<'a> {
    db: Option<&'a Db>,
    casefold: bool,
    fs: Fs<'a>,
}

impl Searcher<'_> {
    /// The directories `element` stands for. An element without `//` is returned without
    /// checking that it exists: every probe below a missing directory fails anyway, so the
    /// answer is the same as kpathsea's and one `stat` cheaper.
    fn element_dirs<'e>(&self, element: &'e Element) -> std::borrow::Cow<'e, [Vec<u8>]> {
        if element.text.is_empty() {
            return std::borrow::Cow::Owned(Vec::new());
        }
        if !element.text.windows(2).any(|w| w == b"//") {
            let mut dirs = Vec::with_capacity(1);
            dir_list_add(&mut dirs, &element.text);
            return std::borrow::Cow::Owned(dirs);
        }
        if element.text[0] == b'/' {
            return std::borrow::Cow::Borrowed(element.dirs.get_or_init(|| self.expand_dirs(&element.text)));
        }
        std::borrow::Cow::Owned(self.expand_dirs(&element.text))
    }

    fn expand_dirs(&self, elt: &[u8]) -> Vec<Vec<u8>> {
        let mut dirs = Vec::new();
        self.expand_elt(&mut dirs, elt, 0);
        dirs
    }

    fn expand_elt(&self, dirs: &mut Vec<Vec<u8>>, elt: &[u8], start: usize) {
        let mut d = start;
        while d < elt.len() {
            if elt[d] == b'/' && elt.get(d + 1) == Some(&b'/') {
                let mut post = d + 1;
                while post < elt.len() && elt[post] == b'/' {
                    post += 1;
                }
                self.do_subdir(dirs, &elt[..d + 1], &elt[post..]);
                return;
            }
            d += 1;
        }
        if self.fs.is_dir(elt) {
            dir_list_add(dirs, elt);
        }
    }

    fn do_subdir(&self, dirs: &mut Vec<Vec<u8>>, name: &[u8], post: &[u8]) {
        let Some(entries) = self.fs.read_dir(name) else {
            return;
        };
        if post.is_empty() {
            dir_list_add(dirs, name);
        } else {
            self.expand_elt(dirs, &concat(&[name, post]), name.len());
        }
        for entry in entries {
            if entry.first() == Some(&b'.') {
                continue;
            }
            let mut potential = concat(&[name, &entry]);
            let Some(links) = self.fs.dir_links(&potential) else {
                continue;
            };
            potential.push(b'/');
            if !post.is_empty() {
                self.expand_elt(dirs, &concat(&[&potential, post]), potential.len());
            }
            if links != 2 {
                self.do_subdir(dirs, &potential, post);
            } else if post.is_empty() {
                dir_list_add(dirs, &potential);
            }
        }
    }

    fn dir_list_search(&self, dirs: &[Vec<u8>], names: &[Vec<u8>], all: bool, casefold: bool) -> Vec<Vec<u8>> {
        let mut ret = Vec::new();
        for dir in dirs {
            for name in names {
                if absolute_p(name, true) {
                    continue;
                }
                let potential = concat(&[dir, name]);
                let found = if casefold { self.fs.casefold_readable(&potential) } else { self.fs.readable(&potential) };
                if let Some(found) = found {
                    ret.push(found);
                    if !all {
                        return ret;
                    }
                }
            }
        }
        ret
    }

    fn absolute_search(&self, name: &[u8]) -> Option<Vec<u8>> {
        self.fs.readable(name).or_else(|| self.casefold.then(|| self.fs.casefold_readable(name)).flatten())
    }

    /// kpathsea's `kpathsea_path_search_list_generic`.
    fn search(&self, elements: &[Element], names: &[Vec<u8>], must_exist: bool, all: bool) -> Vec<Vec<u8>> {
        let mut ret = Vec::new();
        let mut all_absolute = true;
        for name in names {
            if absolute_p(name, true) {
                if let Some(found) = self.absolute_search(name) {
                    ret.push(found);
                    if !all {
                        return ret;
                    }
                }
            } else {
                all_absolute = false;
            }
        }
        if !all_absolute {
            for element in elements {
                let mut found = match self.db {
                    Some(db) if element.in_db => {
                        let fs = self.fs;
                        Some(db.search_list(names, &element.text, all, &mut |p| fs.readable(p)))
                    }
                    _ => None,
                };
                let needs_disk = match &found {
                    None => true,
                    Some(hits) => must_exist && hits.is_empty(),
                };
                if element.disk && needs_disk {
                    let dirs = self.element_dirs(element);
                    if !dirs.is_empty() {
                        let mut hits = self.dir_list_search(&dirs, names, all, false);
                        if hits.is_empty() && self.casefold {
                            hits = self.dir_list_search(&dirs, names, all, true);
                        }
                        found = Some(hits);
                    }
                }
                if let Some(mut hits) = found
                    && !hits.is_empty()
                {
                    if all {
                        ret.append(&mut hits);
                    } else {
                        ret.push(hits.swap_remove(0));
                        break;
                    }
                }
            }
        }
        let mut unique: Vec<Vec<u8>> = Vec::with_capacity(ret.len());
        for found in ret {
            if !unique.contains(&found) {
                unique.push(found);
            }
        }
        unique
    }
}

fn dir_list_add(dirs: &mut Vec<Vec<u8>>, dir: &[u8]) {
    let mut saved = dir.to_vec();
    if saved.last() != Some(&b'/') {
        saved.push(b'/');
    }
    dirs.push(saved);
}

fn parse_elements(path: &str, db: &Db) -> Vec<Element> {
    path_elements(path).into_iter().map(|e| Element::parse(e, db)).collect()
}

impl State {
    pub(crate) fn build(env: HashMap<String, String>, progname: &str, cwd: Option<&Path>) -> State {
        let case_cache = CaseCache::default();
        let fs = Fs { cwd, case_cache: &case_cache };
        let mut vars = Vars::new(env, progname);
        let mut warnings = Vec::new();
        let mut sources = Vec::new();

        let no_db = Db::default();
        let cnf_path = init_path(&vars, DEFAULT_TEXMFCNF, &["TEXMFCNF"]);
        let cnf_elements = parse_elements(&cnf_path, &no_db);
        let bootstrap = Searcher { db: None, casefold: false, fs };
        let cnf_files = bootstrap.search(&cnf_elements, &[b"texmf.cnf".to_vec()], true, true);
        let mut cnf = HashMap::new();
        for file in &cnf_files {
            let path = fs.resolve(file);
            match std::fs::read(&path) {
                Ok(text) => parse_cnf(&text, &path.to_string_lossy(), &mut cnf, &mut warnings),
                Err(error) => warnings.push(format!("kpathsea: cannot read {}: {error}", path.display())),
            }
            sources.push(Source::new(path));
        }
        if cnf_files.is_empty() {
            warnings.push(format!("kpathsea: configuration file texmf.cnf not found in these directories: {cnf_path}"));
        }
        vars.set_cnf(cnf);
        let casefold = vars.flag("texmf_casefold_search");
        let try_std_extension_first = vars.flag("try_std_extension_first");

        let db_path = remove_dbonly(&init_path(&vars, DEFAULT_PATH, &["TEXMFDBS"]));
        let db_elements = parse_elements(&db_path, &no_db);
        let finder = Searcher { db: None, casefold, fs };
        let found = finder.search(&db_elements, &[b"ls-r".to_vec(), b"ls-R".to_vec()], true, true);
        let mut db_paths: Vec<Vec<u8>> = Vec::new();
        for (i, path) in found.iter().enumerate() {
            let shadowed_by_next =
                found.get(i + 1).is_some_and(|next| path.eq_ignore_ascii_case(next) && fs.same_file(path, next));
            if !shadowed_by_next {
                db_paths.push(path.clone());
            }
        }
        let resolved: Vec<PathBuf> = db_paths.iter().map(|p| fs.resolve(p)).collect();
        sources.extend(resolved.iter().cloned().map(Source::new));
        let ls_rs: Vec<LsR<'_>> = db_paths.iter().zip(&resolved).map(|(path, file)| LsR { path, file }).collect();
        let mut db = Db::build(&ls_rs, &mut warnings);
        let alias_finder = Searcher { db: Some(&db), casefold, fs };
        let alias_elements = parse_elements(&db_path, &db);
        let alias_files = alias_finder.search(&alias_elements, &[b"aliases".to_vec()], true, true);
        let mut alias_texts = Vec::new();
        for file in alias_files {
            let resolved = fs.resolve(&file);
            if let Ok(text) = std::fs::read(&resolved) {
                alias_texts.push(text);
            }
            sources.push(Source::new(resolved));
        }
        for text in alias_texts {
            db.add_aliases(&text);
        }

        let formats = Format::ALL
            .iter()
            .map(|format| {
                let spec = format.spec();
                let path = init_path(&vars, DEFAULT_PATH, spec.envs);
                FormatInfo { elements: parse_elements(&path, &db), path }
            })
            .collect();
        let cnf_files = cnf_files.into_iter().map(|f| fs.resolve(&f)).collect();
        let db_files = db_paths.into_iter().map(|f| fs.resolve(&f)).collect();

        State {
            vars,
            db,
            formats,
            try_std_extension_first,
            casefold,
            fontmap: OnceLock::new(),
            case_cache,
            sources,
            warnings,
            cnf_files,
            db_files,
        }
    }

    pub(crate) fn format_info(&self, format: Format) -> &FormatInfo {
        &self.formats[format as usize]
    }

    pub(crate) fn changed(&self) -> bool {
        self.sources.iter().any(Source::changed)
            || self.fontmap.get().is_some_and(|map| map.sources.iter().any(Source::changed))
    }

    fn searcher<'a>(&'a self, cwd: Option<&'a Path>) -> Searcher<'a> {
        Searcher {
            db: self.db.is_enabled().then_some(&self.db),
            casefold: self.casefold,
            fs: Fs { cwd, case_cache: &self.case_cache },
        }
    }

    /// The names, without `suffix`, of the files ending in it on the path of `format`, sorted.
    pub(crate) fn names_with_suffix(&self, suffix: &str, format: Format, cwd: Option<&Path>) -> Vec<String> {
        let searcher = self.searcher(cwd);
        let mut names = BTreeSet::new();
        for element in &self.format_info(format).elements {
            if element.in_db {
                let found = self.db.names_with_suffix(suffix.as_bytes(), &element.text);
                names.extend(found.map(|name| String::from_utf8_lossy(name).into_owned()));
            } else if element.disk {
                for dir in searcher.element_dirs(element).iter() {
                    let dir = Path::new(OsStr::from_bytes(dir));
                    let dir = cwd.map_or_else(|| dir.to_path_buf(), |cwd| cwd.join(dir));
                    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
                    names.extend(files.filter_map(|f| Some(f.file_name().to_str()?.strip_suffix(suffix)?.to_string())));
                }
            }
        }
        names.into_iter().filter(|name| !name.is_empty()).collect()
    }

    /// kpathsea's `kpathsea_find_file_generic`, without running mktex scripts.
    pub(crate) fn find(
        &self,
        name: &str,
        format: Format,
        must_exist: bool,
        all: bool,
        cwd: Option<&Path>,
    ) -> Vec<PathBuf> {
        let spec = format.spec();
        let name = self.vars.expand(name);
        let has_any_suffix = name.rfind('.').is_some_and(|dot| !name[dot..].contains('/'));
        let has_potential_suffix = spec.suffixes.iter().chain(spec.alt_suffixes).any(|s| name.ends_with(s));
        let use_fontmaps = format == Format::Tfm;
        let searcher = self.searcher(cwd);

        let mut targets: Vec<Vec<u8>> = Vec::new();
        let asis = |targets: &mut Vec<Vec<u8>>| {
            if has_potential_suffix || !spec.suffix_search_only {
                targets.push(name.as_bytes().to_vec());
                if use_fontmaps {
                    self.add_fontmap_names(targets, &name, cwd);
                }
            }
        };
        let suffixed = |targets: &mut Vec<Vec<u8>>| {
            if has_potential_suffix {
                return;
            }
            for ext in spec.suffixes {
                let with_suffix = format!("{name}{ext}");
                targets.push(with_suffix.as_bytes().to_vec());
                if use_fontmaps {
                    self.add_fontmap_names(targets, &with_suffix, cwd);
                }
            }
        };
        if has_any_suffix && !self.try_std_extension_first {
            asis(&mut targets);
            suffixed(&mut targets);
        } else {
            suffixed(&mut targets);
            asis(&mut targets);
        }

        let elements = &self.format_info(format).elements;
        let mut found = searcher.search(elements, &targets, false, all);
        if found.is_empty() && must_exist {
            let mut targets = Vec::new();
            if !has_potential_suffix && spec.suffix_search_only {
                targets.extend(spec.suffixes.iter().map(|ext| format!("{name}{ext}").into_bytes()));
            }
            if has_potential_suffix || !spec.suffix_search_only {
                targets.push(name.as_bytes().to_vec());
            }
            found = searcher.search(elements, &targets, true, all);
        }
        found.into_iter().map(to_path).collect()
    }

    fn add_fontmap_names(&self, targets: &mut Vec<Vec<u8>>, key: &str, cwd: Option<&Path>) {
        let map = self.fontmap.get_or_init(|| self.read_fontmaps(cwd));
        let suffix = find_suffix(key);
        let hits = map.aliases.get(key).or_else(|| {
            let suffix = suffix?;
            map.aliases.get(&key[..key.len() - suffix.len() - 1])
        });
        for real in hits.into_iter().flatten() {
            let name = match suffix {
                Some(suffix) if find_suffix(real).is_none() => format!("{real}.{suffix}"),
                _ => real.clone(),
            };
            targets.push(name.into_bytes());
        }
    }

    fn read_fontmaps(&self, cwd: Option<&Path>) -> FontMap {
        let mut map = FontMap { aliases: HashMap::new(), sources: Vec::new() };
        let searcher = self.searcher(cwd);
        let elements = &self.format_info(Format::Map).elements;
        for file in searcher.search(elements, &[b"texfonts.map".to_vec()], true, true) {
            self.parse_fontmap(&searcher, elements, &file, &mut map, 0);
        }
        map
    }

    fn parse_fontmap(
        &self,
        searcher: &Searcher<'_>,
        elements: &[Element],
        file: &[u8],
        map: &mut FontMap,
        depth: usize,
    ) {
        let path = searcher.fs.resolve(file);
        let Ok(text) = std::fs::read(&path) else {
            return;
        };
        map.sources.push(Source::new(path));
        for raw in split_lines(&text) {
            let mut line = raw;
            if let Some(percent) = line.iter().rposition(|&b| b == b'%') {
                line = &line[..percent];
            } else if let Some(at) = line.windows(2).position(|w| w == b"@c") {
                line = &line[..at];
            }
            let mut tokens = line
                .split(|&b| crate::path::is_space(b))
                .filter(|t| !t.is_empty())
                .map(|t| String::from_utf8_lossy(t).into_owned());
            let Some(filename) = tokens.next() else {
                continue;
            };
            let Some(alias) = tokens.next() else {
                continue;
            };
            if filename == "include" {
                if depth < 32
                    && let Some(include) =
                        searcher.search(elements, &[alias.into_bytes()], false, false).into_iter().next()
                {
                    self.parse_fontmap(searcher, elements, &include, map, depth + 1);
                }
                continue;
            }
            map.aliases.entry(alias).or_default().push(filename);
        }
    }
}
