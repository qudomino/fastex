//! An in-process reimplementation of kpathsea's file lookup, faithful to TeX Live's
//! `kpsewhich`: the texmf.cnf cascade, `ls-R` databases, `!!` and `//` path elements,
//! program-qualified variables and environment overrides.

mod db;
mod fs;
mod path;
mod state;
mod vars;

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use state::State;

/// The file formats kpathsea distinguishes, each with its own search path and suffixes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Tex,
    Tfm,
    Vf,
    Type1,
    Enc,
    Map,
    Web2c,
    Bib,
    Bst,
}

pub(crate) struct FormatSpec {
    kpsewhich_name: &'static str,
    envs: &'static [&'static str],
    suffixes: &'static [&'static str],
    alt_suffixes: &'static [&'static str],
    suffix_search_only: bool,
}

impl Format {
    pub const ALL: [Format; 9] = [
        Format::Tex,
        Format::Tfm,
        Format::Vf,
        Format::Type1,
        Format::Enc,
        Format::Map,
        Format::Web2c,
        Format::Bib,
        Format::Bst,
    ];

    pub(crate) fn spec(self) -> &'static FormatSpec {
        match self {
            Format::Tex => &FormatSpec {
                kpsewhich_name: "tex",
                envs: &["TEXINPUTS"],
                suffixes: &[".tex"],
                alt_suffixes: &[".sty", ".cls", ".fd", ".aux", ".bbl", ".def", ".clo", ".ldf"],
                suffix_search_only: false,
            },
            Format::Tfm => &FormatSpec {
                kpsewhich_name: "tfm",
                envs: &["TFMFONTS", "TEXFONTS"],
                suffixes: &[".tfm"],
                alt_suffixes: &[],
                suffix_search_only: true,
            },
            Format::Vf => &FormatSpec {
                kpsewhich_name: "vf",
                envs: &["VFFONTS", "TEXFONTS"],
                suffixes: &[".vf"],
                alt_suffixes: &[],
                suffix_search_only: true,
            },
            Format::Type1 => &FormatSpec {
                kpsewhich_name: "type1 fonts",
                envs: &["T1FONTS", "T1INPUTS", "TEXFONTS", "TEXPSHEADERS", "PSHEADERS"],
                suffixes: &[".pfa", ".pfb"],
                alt_suffixes: &[],
                suffix_search_only: false,
            },
            Format::Enc => &FormatSpec {
                kpsewhich_name: "enc files",
                envs: &["ENCFONTS", "TEXFONTS"],
                suffixes: &[".enc"],
                alt_suffixes: &[],
                suffix_search_only: true,
            },
            Format::Map => &FormatSpec {
                kpsewhich_name: "map",
                envs: &["TEXFONTMAPS", "TEXFONTS"],
                suffixes: &[".map"],
                alt_suffixes: &[],
                suffix_search_only: false,
            },
            Format::Web2c => &FormatSpec {
                kpsewhich_name: "web2c files",
                envs: &["WEB2C"],
                suffixes: &[],
                alt_suffixes: &[],
                suffix_search_only: false,
            },
            Format::Bib => &FormatSpec {
                kpsewhich_name: "bib",
                envs: &["BIBINPUTS", "TEXBIB"],
                suffixes: &[".bib"],
                alt_suffixes: &[],
                suffix_search_only: true,
            },
            Format::Bst => &FormatSpec {
                kpsewhich_name: "bst",
                envs: &["BSTINPUTS"],
                suffixes: &[".bst"],
                alt_suffixes: &[],
                suffix_search_only: false,
            },
        }
    }

    /// The name `kpsewhich -format=` accepts for this format.
    pub fn kpsewhich_name(self) -> &'static str {
        self.spec().kpsewhich_name
    }

    /// The format `kpsewhich` guesses from a file name's suffix, among those supported here.
    pub fn from_file_name(name: &str) -> Option<Format> {
        Format::ALL.into_iter().find(|format| {
            let spec = format.spec();
            spec.suffixes.iter().chain(spec.alt_suffixes).any(|s| name.ends_with(s))
        })
    }
}

struct Shared {
    progname: String,
    env: HashMap<String, String>,
    state: RwLock<Arc<State>>,
}

/// A kpathsea instance for one program name. Clones share the parsed configuration and
/// databases; all methods take `&self` and are safe to call from many threads.
#[derive(Clone)]
pub struct Kpse {
    shared: Arc<Shared>,
    cwd: Option<Arc<Path>>,
}

/// Configures a [`Kpse`] before the configuration files and databases are read.
pub struct KpseBuilder {
    progname: String,
    engine: Option<String>,
    program: Option<PathBuf>,
    env: HashMap<String, String>,
    cwd: Option<PathBuf>,
}

impl KpseBuilder {
    /// Sets `$engine`, as `kpsewhich -engine` and the TeX engines do.
    pub fn engine(mut self, engine: &str) -> Self {
        self.engine = Some(engine.to_string());
        self
    }

    /// The TeX binary whose location defines `$SELFAUTOLOC` and its parents.
    pub fn program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = Some(program.into());
        self
    }

    /// Overrides one environment variable as seen by kpathsea.
    pub fn env_var(mut self, name: &str, value: &str) -> Self {
        self.env.insert(name.to_string(), value.to_string());
        self
    }

    /// Replaces the whole environment seen by kpathsea.
    pub fn env(mut self, env: HashMap<String, String>) -> Self {
        self.env = env;
        self
    }

    /// The directory that `.` and other relative path elements resolve against;
    /// the process's current directory by default.
    pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    pub fn build(self) -> Kpse {
        let program = self.program.unwrap_or_else(default_program);
        let self_dir = program
            .canonicalize()
            .unwrap_or(program)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut env = self.env;
        let mut dir = self_dir.as_os_str().as_bytes().to_vec();
        for var in ["SELFAUTOLOC", "SELFAUTODIR", "SELFAUTOPARENT", "SELFAUTOGRANDPARENT"] {
            env.insert(var.to_string(), String::from_utf8_lossy(&dir).into_owned());
            dir = path::dirname(&dir).to_vec();
        }
        env.insert("progname".to_string(), self.progname.clone());
        if let Some(engine) = self.engine {
            env.insert("engine".to_string(), engine);
        }
        let state = State::build(env.clone(), &self.progname, self.cwd.as_deref());
        Kpse {
            shared: Arc::new(Shared { progname: self.progname, env, state: RwLock::new(Arc::new(state)) }),
            cwd: self.cwd.map(Arc::from),
        }
    }
}

fn default_program() -> PathBuf {
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path).map(|dir| dir.join("pdftex")).find(|candidate| is_executable(candidate))
    });
    on_path.unwrap_or_else(|| PathBuf::from("/Library/TeX/texbin/pdftex"))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| !m.is_dir() && m.permissions().mode() & 0o111 != 0)
}

impl Kpse {
    /// Reads the configuration for `progname` (e.g. `pdflatex`), locating TeX Live through
    /// `pdftex` on `PATH`.
    pub fn new(progname: &str) -> Kpse {
        Kpse::builder(progname).build()
    }

    pub fn builder(progname: &str) -> KpseBuilder {
        KpseBuilder {
            progname: progname.to_string(),
            engine: None,
            program: None,
            env: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
            cwd: None,
        }
    }

    /// A handle sharing this instance's configuration whose relative path elements resolve
    /// against `dir`.
    pub fn with_current_dir(&self, dir: impl Into<PathBuf>) -> Kpse {
        Kpse { shared: self.shared.clone(), cwd: Some(Arc::from(dir.into())) }
    }

    fn state(&self) -> Arc<State> {
        self.shared.state.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    /// The file `kpsewhich -progname=P -format=F NAME` prints, spelled the same way.
    pub fn find(&self, name: &str, format: Format) -> Option<PathBuf> {
        self.state().find(name, format, false, false, self.cwd.as_deref()).into_iter().next()
    }

    /// As [`Kpse::find`] with `-must-exist`: after a database miss, also searches the disk
    /// below non-`!!` database trees. Never runs mktex scripts.
    pub fn find_must_exist(&self, name: &str, format: Format) -> Option<PathBuf> {
        self.state().find(name, format, true, false, self.cwd.as_deref()).into_iter().next()
    }

    /// Every match, in precedence order, as `kpsewhich -all` prints them.
    pub fn find_all(&self, name: &str, format: Format) -> Vec<PathBuf> {
        self.state().find(name, format, false, true, self.cwd.as_deref())
    }

    /// The names, without `suffix`, of the files ending in it that lie on the search path
    /// of `format`, sorted. Files listed in a database are not looked for on disk.
    pub fn names_with_suffix(&self, suffix: &str, format: Format) -> Vec<String> {
        self.state().names_with_suffix(suffix, format, self.cwd.as_deref())
    }

    /// The expanded value of a configuration variable, as `kpsewhich -var-value`.
    pub fn var_value(&self, var: &str) -> Option<String> {
        self.state().vars.value(var)
    }

    /// The search path of `format`, as `kpsewhich -show-path`.
    pub fn search_path(&self, format: Format) -> String {
        self.state().format_info(format).path.clone()
    }

    pub fn progname(&self) -> &str {
        &self.shared.progname
    }

    /// The texmf.cnf files read, highest precedence first.
    pub fn config_files(&self) -> Vec<PathBuf> {
        self.state().cnf_files.clone()
    }

    /// The `ls-R` databases read.
    pub fn database_files(&self) -> Vec<PathBuf> {
        self.state().db_files.clone()
    }

    /// Problems kpathsea would have printed while reading the configuration.
    pub fn warnings(&self) -> Vec<String> {
        self.state().warnings.clone()
    }

    /// Rereads every texmf.cnf and `ls-R` and forgets cached directory listings. Lookups
    /// already running finish against the old state.
    pub fn refresh(&self) {
        let fresh = State::build(self.shared.env.clone(), &self.shared.progname, self.cwd.as_deref());
        *self.shared.state.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(fresh);
    }

    /// Refreshes if a texmf.cnf, `ls-R`, `aliases` or `texfonts.map` read so far has changed
    /// on disk; returns whether it did.
    pub fn refresh_if_changed(&self) -> bool {
        let changed = self.state().changed();
        if changed {
            self.refresh();
        }
        changed
    }
}

impl std::fmt::Debug for Kpse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kpse").field("progname", &self.shared.progname).field("cwd", &self.cwd).finish_non_exhaustive()
    }
}
