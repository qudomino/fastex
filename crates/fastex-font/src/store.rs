//! Long-lived cache of everything font-related, shared across rebuilds so that ids
//! stay stable and nothing is loaded twice.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fastex_display::{FaceId, FontId, FontInstance, GlyphId, GlyphSource, Outline};

use crate::enc::parse_encoding;
use crate::kpse::Kpse;
use crate::map::{MapEntry, MapFile};
use crate::tfm::Tfm;
use crate::type1::Type1Font;

pub struct Face {
    pub ps_name: String,
    pub path: PathBuf,
    pub font: Arc<Type1Font>,
    /// Glyph space to unit text space, including SlantFont and ExtendFont.
    pub matrix: [f64; 4],
    pub outlines: Vec<Option<Outline>>,
}

/// A non-virtual TFM font resolved to an outline face.
#[derive(Clone, Debug)]
pub struct NativeFont {
    pub face: FaceId,
    pub glyphs: Arc<[Option<GlyphId>; 256]>,
}

pub struct FontStore {
    pub kpse: Kpse,
    map: Option<Option<MapFile>>,
    map_name: String,
    tfms: HashMap<String, Option<Arc<Tfm>>>,
    vfs: HashMap<String, Option<Arc<Vec<u8>>>>,
    type1: HashMap<PathBuf, Option<Arc<Type1Font>>>,
    encodings: HashMap<String, Option<Arc<Vec<Option<String>>>>>,
    natives: HashMap<String, Option<NativeFont>>,
    faces: Vec<Face>,
    face_index: HashMap<(PathBuf, u64, u64), FaceId>,
    fonts: Vec<FontInstance>,
    font_index: HashMap<(FaceId, i32), FontId>,
    pub warnings: Vec<String>,
}

impl Default for FontStore {
    fn default() -> Self {
        FontStore::new()
    }
}

impl FontStore {
    pub fn new() -> FontStore {
        FontStore::with_map("pdftex.map")
    }

    pub fn with_map(map_name: &str) -> FontStore {
        FontStore {
            kpse: Kpse::new(),
            map: None,
            map_name: map_name.to_string(),
            tfms: HashMap::new(),
            vfs: HashMap::new(),
            type1: HashMap::new(),
            encodings: HashMap::new(),
            natives: HashMap::new(),
            faces: Vec::new(),
            face_index: HashMap::new(),
            fonts: Vec::new(),
            font_index: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    fn warn(&mut self, message: String) {
        if !self.warnings.contains(&message) {
            self.warnings.push(message);
        }
    }

    /// Looks up the TFM and VF files of all `names` in one batch.
    pub fn prefetch_metrics<S: AsRef<str>>(&mut self, names: &[S]) {
        let mut files: Vec<String> = names
            .iter()
            .filter(|n| !self.tfms.contains_key(n.as_ref()))
            .flat_map(|n| [format!("{}.tfm", n.as_ref()), format!("{}.vf", n.as_ref())])
            .collect();
        if self.map.is_none() {
            files.push(self.map_name.clone());
        }
        self.kpse.prefetch(&files);
    }

    /// Looks up the outline and encoding files of all non-virtual `names` in one batch.
    pub fn prefetch_outlines<S: AsRef<str>>(&mut self, names: &[S]) {
        let mut files = Vec::new();
        for name in names {
            if self.natives.contains_key(name.as_ref()) {
                continue;
            }
            if let Some(entry) = self.map_entry(name.as_ref()) {
                files.extend(entry.font_file);
                files.extend(entry.encoding_file);
            }
        }
        self.kpse.prefetch(&files);
    }

    pub fn tfm(&mut self, name: &str) -> Option<Arc<Tfm>> {
        if let Some(cached) = self.tfms.get(name) {
            return cached.clone();
        }
        let file = format!("{name}.tfm");
        let loaded = match self.kpse.find(&file) {
            None => {
                self.warn(format!("font metrics {file} not found by kpsewhich"));
                None
            }
            Some(path) => match std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|d| Tfm::parse(&d).map_err(|e| e.to_string()))
            {
                Ok(tfm) => Some(Arc::new(tfm)),
                Err(error) => {
                    self.warn(format!("cannot load {}: {error}", path.display()));
                    None
                }
            },
        };
        self.tfms.insert(name.to_string(), loaded.clone());
        loaded
    }

    pub fn virtual_font(&mut self, name: &str) -> Option<Arc<Vec<u8>>> {
        if let Some(cached) = self.vfs.get(name) {
            return cached.clone();
        }
        let loaded = self
            .kpse
            .find(&format!("{name}.vf"))
            .and_then(|path| std::fs::read(path).ok())
            .map(Arc::new);
        self.vfs.insert(name.to_string(), loaded.clone());
        loaded
    }

    pub fn map_entry(&mut self, tfm_name: &str) -> Option<MapEntry> {
        if self.map.is_none() {
            let loaded = self
                .kpse
                .find(&self.map_name.clone())
                .and_then(|p| std::fs::read(p).ok())
                .map(MapFile::new);
            if loaded.is_none() {
                self.warn(format!(
                    "font map {} not found; no outlines will be available",
                    self.map_name
                ));
            }
            self.map = Some(loaded);
        }
        self.map.as_ref().unwrap().as_ref()?.lookup(tfm_name)
    }

    fn load_type1(&mut self, path: &Path) -> Option<Arc<Type1Font>> {
        if let Some(cached) = self.type1.get(path) {
            return cached.clone();
        }
        let loaded = match std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|d| Type1Font::parse(&d).map_err(|e| e.to_string()))
        {
            Ok(font) => Some(Arc::new(font)),
            Err(error) => {
                self.warn(format!(
                    "cannot load Type 1 font {}: {error}",
                    path.display()
                ));
                None
            }
        };
        self.type1.insert(path.to_path_buf(), loaded.clone());
        loaded
    }

    fn encoding(&mut self, file: &str) -> Option<Arc<Vec<Option<String>>>> {
        if let Some(cached) = self.encodings.get(file) {
            return cached.clone();
        }
        let loaded = match self.kpse.find(file) {
            None => {
                self.warn(format!("encoding file {file} not found by kpsewhich"));
                None
            }
            Some(path) => match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|t| parse_encoding(&t).map_err(|e| e.to_string()))
            {
                Ok(enc) => Some(Arc::new(enc)),
                Err(error) => {
                    self.warn(format!("cannot load encoding {}: {error}", path.display()));
                    None
                }
            },
        };
        self.encodings.insert(file.to_string(), loaded.clone());
        loaded
    }

    fn face(&mut self, path: PathBuf, font: Arc<Type1Font>, entry: &MapEntry) -> FaceId {
        let key = (path.clone(), entry.slant.to_bits(), entry.extend.to_bits());
        if let Some(&id) = self.face_index.get(&key) {
            return id;
        }
        let mut outlines = Vec::with_capacity(font.glyph_count());
        let mut failures = Vec::new();
        for glyph in 0..font.glyph_count() as u32 {
            match font.outline(glyph) {
                Ok(outline) => outlines.push(Some(outline)),
                Err(error) => {
                    failures.push(format!("{}: {error}", font.glyph_names[glyph as usize]));
                    outlines.push(None);
                }
            }
        }
        if !failures.is_empty() {
            self.warn(format!(
                "{}: {} glyphs failed to interpret ({})",
                path.display(),
                failures.len(),
                failures.join("; ")
            ));
        }
        let [a, b, c, d, _, _] = font.font_matrix;
        let matrix = [
            entry.extend * a + entry.slant * b,
            b,
            entry.extend * c + entry.slant * d,
            d,
        ];
        let id = FaceId(self.faces.len() as u32);
        self.faces.push(Face {
            ps_name: entry
                .ps_name
                .clone()
                .unwrap_or_else(|| font.font_name.clone()),
            path,
            font,
            matrix,
            outlines,
        });
        self.face_index.insert(key, id);
        id
    }

    /// Resolves a non-virtual TFM font to an outline face through the font map.
    pub fn native(&mut self, tfm_name: &str) -> Option<NativeFont> {
        if let Some(cached) = self.natives.get(tfm_name) {
            return cached.clone();
        }
        let resolved = self.resolve_native(tfm_name);
        self.natives.insert(tfm_name.to_string(), resolved.clone());
        resolved
    }

    fn resolve_native(&mut self, tfm_name: &str) -> Option<NativeFont> {
        let Some(entry) = self.map_entry(tfm_name) else {
            self.warn(format!(
                "{tfm_name} is not in {}; its glyphs are drawn as boxes",
                self.map_name
            ));
            return None;
        };
        let Some(file) = entry.font_file.clone() else {
            self.warn(format!(
                "map entry for {tfm_name} names no font file; its glyphs are drawn as boxes"
            ));
            return None;
        };
        let Some(path) = self.kpse.find(&file) else {
            self.warn(format!(
                "font file {file} for {tfm_name} not found by kpsewhich"
            ));
            return None;
        };
        let font = self.load_type1(&path)?;
        let encoding = match &entry.encoding_file {
            Some(enc) => self.encoding(enc)?.as_ref().clone(),
            None => font.builtin_encoding(),
        };
        let mut glyphs = [None; 256];
        for (code, name) in encoding.iter().enumerate().take(256) {
            glyphs[code] = name
                .as_deref()
                .and_then(|n| font.glyph_by_name(n))
                .map(GlyphId);
        }
        let face = self.face(path, font, &entry);
        Some(NativeFont {
            face,
            glyphs: Arc::new(glyphs),
        })
    }

    pub fn instance(&mut self, face: FaceId, size: i32) -> FontId {
        if let Some(&id) = self.font_index.get(&(face, size)) {
            return id;
        }
        let [a, b, c, d] = self.faces[face.0 as usize].matrix;
        let s = size as f64;
        let id = FontId(self.fonts.len() as u32);
        self.fonts.push(FontInstance {
            face,
            size,
            matrix: [s * a, -s * b, s * c, -s * d],
        });
        self.font_index.insert((face, size), id);
        id
    }

    pub fn face_info(&self, face: FaceId) -> Option<&Face> {
        self.faces.get(face.0 as usize)
    }

    pub fn font_count(&self) -> usize {
        self.fonts.len()
    }
}

impl GlyphSource for FontStore {
    fn font(&self, id: FontId) -> Option<FontInstance> {
        self.fonts.get(id.0 as usize).copied()
    }

    fn outline(&self, face: FaceId, glyph: GlyphId) -> Option<&Outline> {
        self.faces
            .get(face.0 as usize)?
            .outlines
            .get(glyph.0 as usize)?
            .as_ref()
    }
}
