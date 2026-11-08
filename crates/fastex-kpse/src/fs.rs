use std::collections::HashMap;
use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::path::{basename, concat, dirname, normalize};

/// Whether each directory probed so far lives on a case-insensitive volume.
#[derive(Default)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) struct CaseCache(Mutex<HashMap<PathBuf, bool>>);

/// File system access relative to a chosen current directory, so that `./foo.tex` keeps its
/// kpathsea spelling while resolving against the document's directory.
#[derive(Clone, Copy)]
pub(crate) struct Fs<'a> {
    pub cwd: Option<&'a Path>,
    pub case_cache: &'a CaseCache,
}

impl Fs<'_> {
    pub(crate) fn resolve(&self, path: &[u8]) -> PathBuf {
        let path = Path::new(OsStr::from_bytes(path));
        match self.cwd {
            Some(cwd) if path.is_relative() => cwd.join(path),
            _ => path.to_path_buf(),
        }
    }

    /// kpathsea's `kpathsea_readable_file`: readable and not a directory.
    pub(crate) fn readable(&self, name: &[u8]) -> Option<Vec<u8>> {
        let name = normalize(name);
        let path = self.resolve(name);
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        if unsafe { libc::access(c_path.as_ptr(), libc::R_OK) } != 0 {
            return None;
        }
        match std::fs::metadata(&path) {
            Ok(meta) if !meta.is_dir() => Some(name.to_vec()),
            _ => None,
        }
    }

    pub(crate) fn dir_links(&self, dir: &[u8]) -> Option<u64> {
        let meta = std::fs::metadata(self.resolve(dir)).ok()?;
        meta.is_dir().then(|| meta.nlink())
    }

    pub(crate) fn is_dir(&self, dir: &[u8]) -> bool {
        self.dir_links(dir).is_some()
    }

    pub(crate) fn read_dir(&self, dir: &[u8]) -> Option<Vec<Vec<u8>>> {
        let entries = std::fs::read_dir(self.resolve(dir)).ok()?;
        Some(
            entries
                .filter_map(Result::ok)
                .map(|e| e.file_name().as_bytes().to_vec())
                .collect(),
        )
    }

    /// kpathsea's `casefold_readable_file`: the first entry of the directory of `name` equal to
    /// its base name up to ASCII case.
    pub(crate) fn casefold_readable(&self, name: &[u8]) -> Option<Vec<u8>> {
        let base = basename(name);
        let dir = dirname(name);
        if self.case_insensitive(dir) {
            return None;
        }
        self.read_dir(dir)?
            .into_iter()
            .filter(|entry| entry.eq_ignore_ascii_case(base))
            .find_map(|entry| self.readable(&concat(&[dir, b"/", &entry])))
    }

    /// On a case-insensitive volume the exact lookup has already found everything a
    /// case-folded scan could.
    #[cfg(target_os = "macos")]
    fn case_insensitive(&self, dir: &[u8]) -> bool {
        let resolved = self.resolve(dir);
        let mut cache = self.case_cache.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(&known) = cache.get(&resolved) {
            return known;
        }
        let Ok(c_path) = CString::new(resolved.as_os_str().as_bytes()) else {
            return false;
        };
        let insensitive = unsafe { libc::pathconf(c_path.as_ptr(), libc::_PC_CASE_SENSITIVE) } == 0;
        cache.insert(resolved, insensitive);
        insensitive
    }

    #[cfg(not(target_os = "macos"))]
    fn case_insensitive(&self, _dir: &[u8]) -> bool {
        false
    }

    pub(crate) fn same_file(&self, a: &[u8], b: &[u8]) -> bool {
        match (
            std::fs::metadata(self.resolve(a)),
            std::fs::metadata(self.resolve(b)),
        ) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }
}
