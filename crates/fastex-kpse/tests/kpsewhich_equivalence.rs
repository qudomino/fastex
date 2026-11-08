use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use fastex_kpse::{Format, Kpse};

const PROGNAMES: [&str; 4] = ["pdftex", "pdflatex", "etex", "tex"];

fn kpsewhich_available() -> bool {
    Command::new("kpsewhich")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn format_of(name: &str) -> Format {
    match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("tfm") => Format::Tfm,
        Some("vf") => Format::Vf,
        Some("pfb" | "pfa") => Format::Type1,
        Some("enc") => Format::Enc,
        Some("map") => Format::Map,
        _ => Format::Tex,
    }
}

fn without_extension(name: &str) -> Option<String> {
    name.rsplit_once('.').map(|(stem, _)| stem.to_string())
}

fn recorded_inputs() -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/recorded-inputs.txt");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

#[derive(Default)]
struct Cases {
    by_format: BTreeMap<FormatKey, BTreeSet<String>>,
    all: BTreeMap<FormatKey, BTreeSet<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct FormatKey(usize);

impl FormatKey {
    fn of(format: Format) -> FormatKey {
        FormatKey(Format::ALL.iter().position(|f| *f == format).unwrap())
    }
    fn format(self) -> Format {
        Format::ALL[self.0]
    }
}

impl Cases {
    fn add(&mut self, format: Format, name: impl Into<String>) {
        let name = name.into();
        if name.is_empty() || name.starts_with('-') || name.chars().any(char::is_control) {
            return;
        }
        self.by_format
            .entry(FormatKey::of(format))
            .or_default()
            .insert(name);
    }

    fn add_with_variants(&mut self, name: &str) {
        let format = format_of(name);
        self.add(format, name);
        if let Some(stem) = without_extension(name) {
            self.add(format, stem);
        }
    }

    fn add_all(&mut self, format: Format, name: impl Into<String>) {
        let name = name.into();
        self.add(format, name.clone());
        self.all
            .entry(FormatKey::of(format))
            .or_default()
            .insert(name);
    }

    fn count(&self) -> usize {
        self.by_format.values().map(BTreeSet::len).sum()
    }
}

struct LsR {
    names: BTreeMap<String, Vec<String>>,
}

fn parse_ls_r(path: &Path) -> LsR {
    let text =
        std::fs::read(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let mut names: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut dir: Option<String> = None;
    for line in String::from_utf8_lossy(&text).lines() {
        if line.ends_with(':') && (line.starts_with('/') || line.starts_with("./")) {
            dir = Some(line.trim_end_matches(':').to_string());
        } else if let Some(dir) = &dir
            && !line.is_empty()
        {
            names.entry(line.to_string()).or_default().push(dir.clone());
        }
    }
    LsR { names }
}

const SAMPLED_EXTENSIONS: [&str; 14] = [
    "tex", "sty", "cls", "def", "cfg", "fd", "clo", "ldf", "tfm", "vf", "pfb", "pfa", "enc", "map",
];

fn evenly<T: Clone>(items: &[T], at_most: usize) -> Vec<T> {
    if items.len() <= at_most {
        return items.to_vec();
    }
    let step = items.len() as f64 / at_most as f64;
    (0..at_most)
        .map(|i| items[(i as f64 * step) as usize].clone())
        .collect()
}

fn add_database_samples(cases: &mut Cases, kpse: &Kpse) {
    let trees: Vec<LsR> = kpse
        .database_files()
        .iter()
        .map(|p| parse_ls_r(p))
        .collect();
    let mut tree_count: BTreeMap<&str, usize> = BTreeMap::new();
    for tree in &trees {
        for name in tree.names.keys() {
            *tree_count.entry(name).or_default() += 1;
        }
    }
    let extension = |name: &str| name.rsplit_once('.').map(|(_, e)| e.to_string());
    for (name, count) in &tree_count {
        if *count > 1 && extension(name).is_some_and(|e| SAMPLED_EXTENSIONS.contains(&e.as_str())) {
            cases.add_all(format_of(name), name.to_string());
        }
    }
    let largest = trees
        .iter()
        .max_by_key(|t| t.names.len())
        .expect("no ls-R databases");
    for ext in SAMPLED_EXTENSIONS {
        let suffix = format!(".{ext}");
        let with_ext: Vec<&String> = largest
            .names
            .keys()
            .filter(|n| n.ends_with(&suffix))
            .collect();
        for name in evenly(&with_ext, 60) {
            cases.add_with_variants(name);
        }
        let duplicated: Vec<&String> = with_ext
            .iter()
            .copied()
            .filter(|n| largest.names[*n].len() > 1)
            .collect();
        for name in evenly(&duplicated, 40) {
            cases.add_all(format_of(name), name.to_string());
        }
    }
}

fn add_font_map_samples(cases: &mut Cases, kpse: &Kpse) {
    let map = kpse
        .find("pdftex.map", Format::Map)
        .expect("pdftex.map not found");
    let text = std::fs::read_to_string(&map).unwrap();
    let mut tfms = Vec::new();
    let mut encs = BTreeSet::new();
    let mut outlines = BTreeSet::new();
    for line in text
        .lines()
        .filter(|l| !l.starts_with('%') && !l.is_empty())
    {
        let mut fields = line.split_whitespace();
        if let Some(tfm) = fields.next() {
            tfms.push(tfm.to_string());
        }
        for field in fields {
            let file = field.trim_start_matches(['<', '[']);
            if file.ends_with(".enc") {
                encs.insert(file.to_string());
            } else if file.ends_with(".pfb") || file.ends_with(".pfa") {
                outlines.insert(file.to_string());
            }
        }
    }
    for tfm in evenly(&tfms, 150) {
        cases.add(Format::Tfm, tfm.clone());
        cases.add(Format::Vf, tfm.clone());
        cases.add(Format::Type1, tfm);
    }
    for enc in evenly(&encs.into_iter().collect::<Vec<_>>(), 150) {
        cases.add_with_variants(&enc);
    }
    for outline in evenly(&outlines.into_iter().collect::<Vec<_>>(), 150) {
        cases.add_with_variants(&outline);
    }
}

fn add_handwritten(cases: &mut Cases) {
    for name in [
        "fastex-no-such-file",
        "fastex-no-such-file.sty",
        "fastex-no-such-file.tex",
        "plain",
        "plain.tex",
        "latex.ltx",
        "etex",
        "etex.src",
        "hyph-en-us",
        "article",
        "article.cls.tex",
        "size10",
        "Article.cls",
        "ARTICLE.CLS",
        "base/article.cls",
        "latex/base/article.cls",
        "tex/latex/base/article.cls",
        "$TEXMFDIST/tex/latex/base/article.cls",
        "${TEXMFDIST}/tex/plain/base/plain.tex",
        "$UNDEFINED_FASTEX_VAR/plain.tex",
        "/usr/local/texlive/2025/texmf-dist/tex/latex/base/article.cls",
        "/usr/local/texlive/2025/texmf-dist/tex/latex/base/article",
        "../article.cls",
        "texmf.cnf",
        "color.cfg",
        "graphics.cfg",
        "pdftex.def",
        "README",
        "README.md",
        "ls-R",
    ] {
        cases.add(Format::Tex, name);
    }
    for format in Format::ALL {
        for name in [
            "cmr10",
            "cmr10.tfm",
            "cmr10.pfb",
            "8r",
            "8r.enc",
            "pdftex",
            "pdftex.map",
            "ptmr7t",
            "ec-lmr10",
        ] {
            cases.add(format, name);
        }
    }
    for name in [
        "psfonts.map",
        "dvipdfm.map",
        "texfonts.map",
        "updmap.map",
        "lm.map",
    ] {
        cases.add_all(Format::Map, name);
    }
    for name in [
        "cmr10", "cmmi10", "ecrm1000", "ecssdc10", "ptmr7t", "phvr7t", "ptmr8r",
    ] {
        cases.add_all(Format::Tfm, name);
    }
}

fn kpsewhich_command(progname: &str, env: &[(String, String)], cwd: &Path) -> Command {
    let mut command = Command::new("kpsewhich");
    command
        .arg(format!("-progname={progname}"))
        .current_dir(cwd);
    for (k, v) in env {
        command.env(k, v);
    }
    command
}

fn run_lines(mut command: Command) -> Vec<String> {
    let output = command.output().expect("cannot run kpsewhich");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

/// One kpsewhich process answers many names: each name is followed by an absolute sentinel
/// file, whose echo marks where the name's answer ends. kpsewhich 6.4.1 prints an empty line
/// for a miss that follows a hit, so empty lines are dropped.
fn kpsewhich_batch(
    setup: &Setup,
    progname: &str,
    format: Format,
    names: &[String],
    all: bool,
) -> Vec<Vec<String>> {
    let sentinel = setup.sentinel(format);
    let mut results = Vec::with_capacity(names.len());
    for chunk in names.chunks(400) {
        let mut command = kpsewhich_command(progname, &setup.env, &setup.cwd);
        command.arg(format!("-format={}", format.kpsewhich_name()));
        if all {
            command.arg("-all");
        }
        for name in chunk {
            command.arg(name).arg(&sentinel);
        }
        let mut current = Vec::new();
        for line in run_lines(command) {
            if line.is_empty() {
                continue;
            }
            if line == sentinel {
                results.push(std::mem::take(&mut current));
            } else {
                current.push(line);
            }
        }
    }
    assert_eq!(
        results.len(),
        names.len(),
        "sentinel framing broke for {progname} {format:?}"
    );
    results
}

fn kpsewhich_single(
    setup: &Setup,
    progname: &str,
    format: Format,
    name: &str,
    all: bool,
) -> Vec<String> {
    let mut command = kpsewhich_command(progname, &setup.env, &setup.cwd);
    command.arg(format!("-format={}", format.kpsewhich_name()));
    if all {
        command.arg("-all");
    }
    command.arg(name);
    run_lines(command)
}

struct Setup {
    label: &'static str,
    env: Vec<(String, String)>,
    cwd: PathBuf,
    sentinels: PathBuf,
}

impl Setup {
    fn sentinel(&self, format: Format) -> String {
        let ext = match format {
            Format::Tex => "tex",
            Format::Tfm => "tfm",
            Format::Vf => "vf",
            Format::Type1 => "pfb",
            Format::Enc => "enc",
            Format::Map => "map",
            Format::Web2c => "tcx",
        };
        self.sentinels
            .join(format!("fastex-kpse-sentinel.{ext}"))
            .to_string_lossy()
            .into_owned()
    }

    fn kpse(&self, progname: &str) -> Kpse {
        let mut builder = Kpse::builder(progname).current_dir(&self.cwd);
        for (k, v) in &self.env {
            builder = builder.env_var(k, v);
        }
        builder.build()
    }
}

#[derive(Default)]
struct Tally {
    checked: usize,
    found: usize,
    batch_artifacts: usize,
    mismatches: Vec<String>,
}

fn compare(setup: &Setup, cases: &Cases, progname: &str, tally: &mut Tally) {
    let kpse = setup.kpse(progname);
    for (all, table) in [(false, &cases.by_format), (true, &cases.all)] {
        for (key, names) in table {
            let format = key.format();
            let names: Vec<String> = names.iter().cloned().collect();
            let expected = kpsewhich_batch(setup, progname, format, &names, all);
            for (name, expected) in names.iter().zip(expected) {
                let ours: Vec<String> = if all {
                    kpse.find_all(name, format)
                } else {
                    kpse.find(name, format).into_iter().collect()
                }
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
                tally.checked += 1;
                if !ours.is_empty() {
                    tally.found += 1;
                }
                if ours == expected {
                    continue;
                }
                let alone = kpsewhich_single(setup, progname, format, name, all);
                if ours == alone {
                    tally.batch_artifacts += 1;
                    continue;
                }
                tally.mismatches.push(format!(
                    "[{}] -progname={progname} -format={:?}{} {name}: kpsewhich {alone:?}, ours {ours:?}",
                    setup.label,
                    format.kpsewhich_name(),
                    if all { " -all" } else { "" },
                ));
            }
        }
    }
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn make_document_dir(root: &Path) -> PathBuf {
    let doc = root.join("doc");
    for file in [
        "foo.tex",
        "foo",
        "bar.baz",
        "bar.baz.tex",
        "onlyplain",
        "article.cls",
        "cmr10.tfm",
        "cmr10.pfb",
        "8r.enc",
        "pdftex.map",
        "mytest.sty",
        "sub/inner.tex",
        "Upper.tex",
        "dirname.tex/placeholder",
        "texfonts.map",
    ] {
        write(&doc.join(file), "% synthetic\n");
    }
    doc
}

fn document_cases() -> Cases {
    let mut cases = Cases::default();
    for name in [
        "foo",
        "foo.tex",
        "./foo",
        "./foo.tex",
        "bar.baz",
        "bar",
        "onlyplain",
        "onlyplain.tex",
        "article.cls",
        "article",
        "mytest.sty",
        "mytest",
        "sub/inner",
        "sub/inner.tex",
        "./sub/inner.tex",
        "upper.tex",
        "UPPER",
        "Upper",
        "dirname.tex",
        "dirname",
        "./nothing.tex",
        "../doc/foo.tex",
        "size10.clo",
    ] {
        cases.add_all(Format::Tex, name);
    }
    for format in Format::ALL {
        for name in [
            "cmr10",
            "cmr10.tfm",
            "cmr10.pfb",
            "8r",
            "8r.enc",
            "pdftex",
            "pdftex.map",
            "texfonts.map",
        ] {
            cases.add_all(format, name);
        }
    }
    cases
}

fn make_env_trees(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let inputs = root.join("inputs");
    write(&inputs.join("deep/x/article.cls"), "% synthetic\n");
    write(&inputs.join("deep/local.sty"), "% synthetic\n");
    let fonts = root.join("fonts");
    write(&fonts.join("cmr10.tfm"), "synthetic");
    write(&fonts.join("fastexlocal.tfm"), "synthetic");
    let home = root.join("home");
    write(&home.join("tex/latex/x/homefile.sty"), "% synthetic\n");
    write(&home.join("tex/latex/article.cls"), "% synthetic\n");
    write(
        &home.join("tex/generic/y/generic-home.tex"),
        "% synthetic\n",
    );
    (inputs, fonts, home)
}

fn env_cases() -> Cases {
    let mut cases = Cases::default();
    for name in [
        "article.cls",
        "local.sty",
        "local",
        "homefile.sty",
        "generic-home",
        "size10.clo",
        "foo",
    ] {
        cases.add_all(Format::Tex, name);
    }
    for name in ["cmr10", "fastexlocal", "cmmi10"] {
        cases.add_all(Format::Tfm, name);
    }
    cases
}

#[test]
fn lookups_match_kpsewhich() {
    if !kpsewhich_available() {
        eprintln!("kpsewhich not on PATH; skipping the equivalence test");
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let sentinels = root.join("sentinels");
    for ext in ["tex", "tfm", "vf", "pfb", "enc", "map", "tcx"] {
        write(
            &sentinels.join(format!("fastex-kpse-sentinel.{ext}")),
            "sentinel",
        );
    }
    let empty_cwd = root.join("empty");
    std::fs::create_dir_all(&empty_cwd).unwrap();
    let doc = make_document_dir(&root);
    let (inputs, fonts, home) = make_env_trees(&root);

    let mut corpus = Cases::default();
    for name in recorded_inputs() {
        corpus.add_with_variants(&name);
    }
    let probe = Kpse::builder("pdflatex").current_dir(&empty_cwd).build();
    add_database_samples(&mut corpus, &probe);
    add_font_map_samples(&mut corpus, &probe);
    add_handwritten(&mut corpus);
    eprintln!(
        "corpus: {} names ({} also compared with -all)",
        corpus.count(),
        corpus.all.values().map(BTreeSet::len).sum::<usize>()
    );

    let plain = |label, cwd: &Path, env: Vec<(String, String)>| Setup {
        label,
        env,
        cwd: cwd.to_path_buf(),
        sentinels: sentinels.clone(),
    };
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let document = document_cases();
    let env_cases = env_cases();
    let runs: Vec<(Setup, &Cases, &[&str])> = vec![
        (plain("texlive", &empty_cwd, vec![]), &corpus, &PROGNAMES),
        (plain("document dir", &doc, vec![]), &document, &PROGNAMES),
        (
            plain(
                "TEXINPUTS=inputs//:",
                &empty_cwd,
                vec![("TEXINPUTS".into(), format!("{}//:", s(&inputs)))],
            ),
            &env_cases,
            &["pdftex", "pdflatex"],
        ),
        (
            plain(
                "TEXINPUTS_pdflatex=inputs//",
                &empty_cwd,
                vec![("TEXINPUTS_pdflatex".into(), format!("{}//", s(&inputs)))],
            ),
            &env_cases,
            &["pdftex", "pdflatex"],
        ),
        (
            plain(
                "TFMFONTS=:fonts",
                &empty_cwd,
                vec![("TFMFONTS".into(), format!(":{}", s(&fonts)))],
            ),
            &env_cases,
            &["pdftex", "pdflatex"],
        ),
        (
            plain(
                "TEXFONTS=fonts::",
                &empty_cwd,
                vec![("TEXFONTS".into(), format!("{}::", s(&fonts)))],
            ),
            &env_cases,
            &["pdftex", "pdflatex"],
        ),
        (
            plain(
                "TEXMFHOME=home",
                &empty_cwd,
                vec![("TEXMFHOME".into(), s(&home))],
            ),
            &env_cases,
            &["pdftex", "pdflatex"],
        ),
    ];

    let tallies: Vec<(String, Tally)> = std::thread::scope(|scope| {
        let handles: Vec<_> = runs
            .iter()
            .flat_map(|(setup, cases, prognames)| {
                prognames.iter().map(move |progname| {
                    scope.spawn(move || {
                        let mut tally = Tally::default();
                        compare(setup, cases, progname, &mut tally);
                        (format!("[{}] {progname}", setup.label), tally)
                    })
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut mismatches = Vec::new();
    let mut checked = 0;
    for (label, tally) in &tallies {
        eprintln!(
            "{label}: {} lookups, {} found, {} mismatches, {} batch artifacts confirmed away",
            tally.checked,
            tally.found,
            tally.mismatches.len(),
            tally.batch_artifacts
        );
        checked += tally.checked;
        mismatches.extend(tally.mismatches.iter().cloned());
    }
    eprintln!(
        "total: {checked} lookups compared, {} mismatches",
        mismatches.len()
    );
    assert!(
        mismatches.is_empty(),
        "differences from kpsewhich:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn search_paths_and_variables_match_kpsewhich() {
    if !kpsewhich_available() {
        eprintln!("kpsewhich not on PATH; skipping the equivalence test");
        return;
    }
    let mut mismatches = Vec::new();
    for progname in PROGNAMES {
        let kpse = Kpse::new(progname);
        for format in Format::ALL {
            let mut command = Command::new("kpsewhich");
            command.arg(format!("-progname={progname}"));
            command.arg(format!("-show-path={}", format.kpsewhich_name()));
            let expected = run_lines(command).join("\n");
            if kpse.search_path(format) != expected {
                mismatches.push(format!(
                    "{progname} -show-path={}: kpsewhich {expected:?}, ours {:?}",
                    format.kpsewhich_name(),
                    kpse.search_path(format)
                ));
            }
        }
        for var in [
            "TEXMF",
            "TEXMFDIST",
            "TEXMFHOME",
            "TEXMFVAR",
            "TEXMFCONFIG",
            "TEXMFLOCAL",
            "TEXINPUTS",
            "TFMFONTS",
            "VFFONTS",
            "T1FONTS",
            "ENCFONTS",
            "TEXFONTMAPS",
            "VARTEXFONTS",
            "TEXMFCNF",
            "TEXMFDBS",
            "SELFAUTOLOC",
            "SELFAUTODIR",
            "SELFAUTOPARENT",
            "SELFAUTOGRANDPARENT",
            "progname",
            "engine",
            "try_std_extension_first",
            "texmf_casefold_search",
            "TEXFORMATS",
            "OSFONTDIR",
            "FASTEX_UNDEFINED",
        ] {
            let mut command = Command::new("kpsewhich");
            command.arg(format!("-progname={progname}"));
            command.arg(format!("-var-value={var}"));
            let expected = run_lines(command).join("\n");
            let ours = kpse.var_value(var).unwrap_or_default();
            if ours != expected {
                mismatches.push(format!(
                    "{progname} -var-value={var}: kpsewhich {expected:?}, ours {ours:?}"
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "differences from kpsewhich:\n{}",
        mismatches.join("\n")
    );
}
