//! A directory holding unsaved buffers at the paths they have relative to the
//! project, for engines that read sources from disk. Searched ahead of the real
//! project directory, it makes the engine see the buffers in place of the files.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};

pub struct ShadowTree {
    dir: PathBuf,
    written: HashMap<PathBuf, u64>,
}

/// What [`ShadowTree::sync`] did.
#[derive(Debug, Default)]
pub struct Overlay {
    /// Buffers now in the shadow tree, relative to the project directory.
    pub overlaid: Vec<PathBuf>,
    /// Buffers outside the project directory, which the shadow tree cannot cover.
    pub outside: Vec<PathBuf>,
}

impl ShadowTree {
    pub fn new(dir: PathBuf) -> ShadowTree {
        ShadowTree {
            dir,
            written: HashMap::new(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the shadow copy of `relative` lives.
    pub fn path_of(&self, relative: &Path) -> PathBuf {
        self.dir.join(relative)
    }

    /// Makes the tree hold exactly the buffers that lie under `project`, writing only
    /// those that changed since the previous call.
    pub fn sync(
        &mut self,
        project: &Path,
        buffers: &BTreeMap<PathBuf, Arc<str>>,
    ) -> Result<Overlay> {
        let mut overlay = Overlay::default();
        let mut wanted = HashMap::new();
        for (path, text) in buffers {
            let Ok(relative) = path.strip_prefix(project) else {
                overlay.outside.push(path.clone());
                continue;
            };
            let mut hasher = DefaultHasher::new();
            text.hash(&mut hasher);
            let hash = hasher.finish();
            if self.written.get(relative) != Some(&hash) {
                let target = self.dir.join(relative);
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("cannot create {}", parent.display()))?;
                }
                std::fs::write(&target, text.as_bytes())
                    .with_context(|| format!("cannot write {}", target.display()))?;
            }
            wanted.insert(relative.to_path_buf(), hash);
            overlay.overlaid.push(relative.to_path_buf());
        }
        for stale in self.written.keys().filter(|p| !wanted.contains_key(*p)) {
            let target = self.dir.join(stale);
            std::fs::remove_file(&target)
                .with_context(|| format!("cannot remove {}", target.display()))?;
        }
        self.written = wanted;
        Ok(overlay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors_buffers_under_the_project_and_drops_closed_ones() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let mut tree = ShadowTree::new(dir.path().join("shadow"));
        let mut buffers = BTreeMap::new();
        buffers.insert(project.join("main.tex"), Arc::from("main"));
        buffers.insert(project.join("sections/intro.tex"), Arc::from("intro"));
        buffers.insert(dir.path().join("elsewhere.tex"), Arc::from("x"));
        let overlay = tree.sync(&project, &buffers).unwrap();
        assert_eq!(overlay.overlaid.len(), 2);
        assert_eq!(overlay.outside, vec![dir.path().join("elsewhere.tex")]);
        let intro = tree.path_of(Path::new("sections/intro.tex"));
        assert_eq!(std::fs::read_to_string(&intro).unwrap(), "intro");

        buffers.remove(&project.join("sections/intro.tex"));
        buffers.insert(project.join("main.tex"), Arc::from("main, edited"));
        tree.sync(&project, &buffers).unwrap();
        assert!(!intro.exists());
        let main = std::fs::read_to_string(tree.path_of(Path::new("main.tex"))).unwrap();
        assert_eq!(main, "main, edited");
    }
}
