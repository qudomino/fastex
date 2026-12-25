//! The preview server: pushes the pages of each build to browsers and editor
//! webviews over a WebSocket, each as soon as it is made. A page is a list of placed runs (see [`fastex_display::runs`]), each
//! named by the hash of its position-independent content. Each connection tracks
//! which fonts, glyph outlines, runs and pages its client holds, so a rebuild sends
//! only the runs that are new; a client keeps the DOM of every run it already shows
//! and only moves it. It forgets pages and runs that are no longer shown when a `doc`
//! message comes that is not `partial`, that is, when a build has ended.
//!
//! The same socket carries source-map queries from the client. Each carries an
//! `id` that its reply repeats:
//!
//! - `{"t":"inverse","id":1,"page":0,"x":…,"y":…}`, a point on a page in sp,
//!   answers `{"t":"inverse","id":1,"gen":…,"source":{"file":…,"line":…,"column":…}}`
//!   or `"source":null`;
//! - `{"t":"open", …}` with the fields of `inverse` answers like it, as
//!   `{"t":"open", …}`, and asks the editor to show the source;
//! - `{"t":"forward","id":2,"file":…,"line":…,"column":…}` answers
//!   `{"t":"forward","id":2,"gen":…,"targets":[{"page":0,"x":…,"y":…,"w":…,"h":…}]}`.
//!
//! Lines count from 1 and columns are byte offsets counted from 0, or null.
//! `/inverse?page=&x=&y=` and `/forward?file=&line=&column=` answer the same over
//! HTTP.
//!
//! The server also sends `{"t":"reveal","gen":…,"targets":[…]}` without being asked,
//! when the client is to show the position the editor named; `targets` is never empty.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRef, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::get;
use crossbeam_channel::Sender;
use fastex_core::display::PageSink;
use fastex_display::graphics::{
    Affine, Drawn, DrawnKind, FillRule, ImageFormat, ImageRef, StrokeStyle, TransformIndex,
};
use fastex_display::mask::DrawnMask;
use fastex_display::pattern::DrawnPattern;
use fastex_display::runs::{Run, runs};
use fastex_display::shading::GradientKind;
use fastex_display::spans::SpanTable;
use fastex_display::state::Opacity;
use fastex_display::{
    ClipIndex, Color, FaceId, FontId, FontInstance, GlyphId, GlyphPaintIndex, GlyphSource, Item, ItemKind, Page,
    StateIndex,
};
use fastex_dvi::Converter;
use fastex_font::FontStore;
use fastex_lsp::{FromPreview, Project, Revealed, SourceLocation};
use serde_json::json;
use tokio::sync::watch;

use crate::sourcemap::{LineBoxes, SourceMap, line_boxes};
use crate::texlive::RunResult;

const CLIENT_HTML: &str = include_str!("client.html");
const CLIENT_CSS: &str = include_str!("client.css");
const CLIENT_JS: &str = include_str!("client.js");
const CANVAS_JS: &str = include_str!("canvas.js");

struct PageEntry {
    hash: u64,
    head: Arc<str>,
    runs: Vec<(u64, Arc<str>)>,
    fonts: Vec<(FontId, FontInstance)>,
    glyphs: Vec<((FaceId, GlyphId), Arc<str>)>,
    images: HashMap<String, ImageRef>,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    generation: u64,
    ok: bool,
    errors: Vec<String>,
    warnings: Vec<String>,
    log_tail: String,
    log: Arc<str>,
    engine: &'static str,
    pages: Vec<Arc<PageEntry>>,
    /// The pages of a run that has not ended yet, or was interrupted. Everything else is
    /// from the last run that ended.
    early: BTreeSet<usize>,
    tex_ms: f64,
    convert_ms: f64,
    source_map: Arc<SourceMap>,
    document: Option<PathBuf>,
    /// The [`Project::generation`] the pages were built from.
    buffers: u64,
}

/// The position the editor wants shown.
#[derive(Clone, Debug)]
pub struct Cue {
    revealed: Revealed,
    /// The generation of the snapshot that was current when the position arrived.
    arrived_at: u64,
}

impl Cue {
    pub fn new(revealed: Revealed, current: &Snapshot) -> Cue {
        Cue { revealed, arrived_at: current.generation }
    }

    /// Whether `snapshot` may lack the text the position points into.
    fn is_newer_than(&self, snapshot: &Snapshot) -> bool {
        snapshot.generation <= self.arrived_at || snapshot.buffers < self.revealed.generation
    }

    /// The message that makes a client showing `snapshot` show the position, when the
    /// position landed on a page.
    fn message(&self, snapshot: &Snapshot) -> Option<String> {
        let SourceLocation { file, line, column } = &self.revealed.source;
        let targets = snapshot.source_map.forward(file, *line, *column);
        (!targets.is_empty())
            .then(|| json!({ "t": "reveal", "gen": snapshot.generation, "targets": targets }).to_string())
    }
}

/// What the preview server shares with the builds and the language server.
#[derive(Clone)]
pub struct Preview {
    pub snapshots: watch::Receiver<Arc<Snapshot>>,
    pub cue: watch::Receiver<Option<Cue>>,
    pub to_editor: Sender<FromPreview>,
}

impl FromRef<Preview> for watch::Receiver<Arc<Snapshot>> {
    fn from_ref(preview: &Preview) -> Self {
        preview.snapshots.clone()
    }
}

impl Snapshot {
    pub fn summary(&self) -> String {
        format!(
            "{} pages, {} {} ms, display list {} ms, {} TeX errors",
            self.pages.len(),
            self.engine,
            self.tex_ms,
            self.convert_ms,
            self.errors.len()
        )
    }

    /// Names the project the snapshot shows; clients remember their place in its
    /// root document.
    pub fn built_from(mut self, project: &Project) -> Snapshot {
        self.document = Some(project.main.clone());
        self.buffers = project.generation;
        self
    }

    #[cfg(test)]
    pub fn page_hashes(&self) -> Vec<u64> {
        self.pages.iter().map(|page| page.hash).collect()
    }

    /// Whether pages of a run that has not ended are among those shown.
    pub fn is_partial(&self) -> bool {
        !self.early.is_empty()
    }

    fn keep_pages_of(&mut self, previous: &Snapshot) {
        self.pages = previous.pages.clone();
        self.source_map = previous.source_map.clone();
        self.early = previous.early.clone();
    }

    /// Puts a page that a run of `document` has just made at its place. Returns whether
    /// that changes what is shown.
    fn show_early(self: &mut Arc<Snapshot>, document: &Path, index: usize, page: Arc<PageEntry>) -> bool {
        let is_of_another = self.document.as_deref() != Some(document);
        let pages = if is_of_another { &[][..] } else { &self.pages };
        if index > pages.len() || pages.get(index).is_some_and(|shown| shown.hash == page.hash) {
            return false;
        }
        if is_of_another {
            let document = Some(document.to_path_buf());
            let generation = self.generation;
            *self = Arc::new(Snapshot { generation, ok: true, engine: "fastex", document, ..Snapshot::default() });
        }
        let shown = Arc::make_mut(self);
        match shown.pages.get_mut(index) {
            Some(place) => *place = page,
            None => shown.pages.push(page),
        }
        shown.early.insert(index);
        true
    }

    /// The source behind a point. For a page of a run that has not ended it is not known yet.
    fn inverse(&self, page: usize, x: i32, y: i32) -> Option<SourceLocation> {
        (!self.early.contains(&page)).then(|| self.source_map.inverse(page, x, y)).flatten()
    }
}

fn millis(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 10_000.0).round() / 10.0
}

fn hex(hash: u64) -> String {
    format!("{hash:016x}")
}

fn css(color: Color) -> String {
    let [r, g, b] = color.to_rgb().map(|v| (v * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The URL path segment naming an image file.
fn image_id(image: &ImageRef) -> String {
    let mut h = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(image, &mut h);
    hex(std::hash::Hasher::finish(&h))
}

fn is_plain(item: &Item) -> bool {
    item.transform == TransformIndex::IDENTITY
        && item.clip == ClipIndex::NONE
        && item.paint == GlyphPaintIndex::FILL
        && item.state == StateIndex::INITIAL
        && matches!(item.kind, ItemKind::Glyph { .. } | ItemKind::Rule { .. } | ItemKind::Placeholder { .. })
}

fn stroke_value(s: &StrokeStyle) -> serde_json::Value {
    json!({"c": css(s.color), "w": s.width, "cap": s.cap, "join": s.join,
           "ml": s.miter_limit, "dash": s.dash, "off": s.dash_phase})
}

/// A drawn item for the client: `m` maps its local coordinates (sp, or big points
/// y up for paths) to sp from the run's origin.
fn vector(drawn: &Drawn, origin: (i32, i32), glyphs: &dyn GlyphSource) -> serde_json::Value {
    let shift = Affine::translate(-origin.0 as f64, -origin.1 as f64);
    let matrix = |m: &Affine| shift.then(m).0.map(|v| (v * 1e4).round() / 1e4);
    let clips: Vec<serde_json::Value> = drawn
        .clips
        .iter()
        .map(|c| json!({"d": c.shape.to_svg_path(), "m": matrix(&c.matrix), "eo": c.rule == FillRule::EvenOdd}))
        .collect();
    let mut v = json!({"m": matrix(&drawn.matrix), "f": css(drawn.color), "clips": clips});
    let o = v.as_object_mut().unwrap();
    for (key, opacity) in [("fo", drawn.fill_opacity), ("so", drawn.stroke_opacity)] {
        if opacity != Opacity::OPAQUE {
            o.insert(key.into(), json!((opacity.get() as f64 * 1e4).round() / 1e4));
        }
    }
    match drawn.kind {
        DrawnKind::GroupStart(mask) => {
            o.insert("group".into(), json!("start"));
            if let Some(DrawnMask { page, of_brightness, matrix: to_page }) = mask {
                let drawn: Vec<serde_json::Value> = page.drawn().iter().map(|d| vector(d, (0, 0), glyphs)).collect();
                let mask = json!({"m": matrix(&to_page), "w": page.width, "h": page.height,
                                  "brightness": of_brightness, "vectors": drawn});
                o.insert("mask".into(), mask);
            }
        }
        DrawnKind::GroupEnd => {
            o.insert("group".into(), json!("end"));
        }
        DrawnKind::Glyph { font, glyph, paint } => {
            o.insert("glyph".into(), json!([font.0, glyph.0]));
            o.insert("fill".into(), json!(paint.is_none_or(|p| p.fill).then_some(false)));
            if let Some(stroke) = paint.and_then(|p| p.stroke_in(&glyphs.font(font)?)) {
                o.insert("stroke".into(), stroke_value(&stroke));
            }
        }
        DrawnKind::Rule { width, height } => {
            o.insert("rect".into(), json!([width, height]));
        }
        DrawnKind::Placeholder { width, height } => {
            o.insert("outline".into(), json!([width, height]));
        }
        DrawnKind::Image { image, width, height } => {
            o.insert("image".into(), json!([image_id(image), width, height]));
        }
        DrawnKind::Shape(shape, pattern) => {
            o.insert("d".into(), json!(shape.to_svg_path()));
            let fill = shape.fill.filter(|_| shape.pattern.is_none() || pattern.is_some());
            o.insert("fill".into(), json!(fill.map(|rule| rule == FillRule::EvenOdd)));
            if let Some(DrawnPattern { tile, matrix }) = pattern {
                let drawn: Vec<serde_json::Value> = tile.drawn().iter().map(|d| vector(d, (0, 0), glyphs)).collect();
                let pattern = json!({"m": matrix.0, "w": tile.width, "h": tile.height, "vectors": drawn});
                o.insert("pattern".into(), pattern);
            }
            if let Some(stroke) = &shape.stroke {
                o.insert("stroke".into(), stroke_value(stroke));
            }
            if let Some(g) = &shape.gradient {
                let stops: Vec<serde_json::Value> = g.focal_stops().iter().map(|(t, c)| json!([t, css(*c)])).collect();
                let (x0, y0) = g.start();
                let (x1, y1) = g.end();
                o.insert(
                    "grad".into(),
                    json!({"radial": g.kind == GradientKind::Radial, "p": [x0, y0, x1, y1], "r": g.coords[5], "stops": stops}),
                );
            }
        }
    }
    v
}

fn run_body(page: &Page, run: &Run, glyphs: &dyn GlyphSource) -> String {
    let (ox, oy) = run.origin;
    let mut palette: Vec<Color> = Vec::new();
    let mut colour = |color: Color| match palette.iter().position(|&c| c == color) {
        Some(index) => index,
        None => {
            palette.push(color);
            palette.len() - 1
        }
    };
    let mut items = String::with_capacity(run.items.len() * 20);
    let mut vectors: Vec<serde_json::Value> = Vec::new();
    for item in &page.items[run.items.clone()] {
        if !items.is_empty() {
            items.push(',');
        }
        let c = colour(page.color(item.color));
        if !is_plain(item) {
            let _ = write!(items, "3,{},0,0,0,{c}", vectors.len());
            vectors.push(serde_json::Value::Array(
                page.drawn_item(item).iter().map(|d| vector(d, (ox, oy), glyphs)).collect(),
            ));
            continue;
        }
        let _ = match item.kind {
            ItemKind::Glyph { font, glyph, x, y } => {
                write!(items, "0,{},{},{},{},{c}", font.0, glyph.0, x - ox, y - oy)
            }
            ItemKind::Rule { x, y, width, height } => write!(items, "1,{},{},{width},{height},{c}", x - ox, y - oy),
            ItemKind::Placeholder { x, y, width, height } => {
                write!(items, "2,{},{},{width},{height},{c}", x - ox, y - oy)
            }
            ItemKind::Path { .. } | ItemKind::Image { .. } | ItemKind::Group { .. } => {
                unreachable!("paths, images and groups are sent as vectors")
            }
        };
    }
    let colors: Vec<String> = palette.into_iter().map(css).collect();
    let text: Vec<serde_json::Value> =
        run.text.iter().map(|span| json!([span.dx, span.dy, span.size, span.text, span.width])).collect();
    format!(
        r#"{{"items":[{items}],"colors":{},"text":{},"vectors":{}}}"#,
        serde_json::to_string(&colors).unwrap(),
        serde_json::Value::Array(text),
        serde_json::Value::Array(vectors),
    )
}

fn page_head(page: &Page, hash: u64, runs: &[Run]) -> String {
    let mut placed = String::with_capacity(runs.len() * 40);
    for run in runs {
        if !placed.is_empty() {
            placed.push(',');
        }
        let _ = write!(placed, r#"["{}",{},{}]"#, hex(run.hash), run.origin.0, run.origin.1);
    }
    format!(
        r#"{{"t":"page","hash":"{}","w":{},"h":{},"bg":{},"runs":[{placed}]"#,
        hex(hash),
        page.width,
        page.height,
        page.background.map_or("null".to_string(), |c| format!("\"{}\"", css(c))),
    )
}

/// What a finished run reports besides its pages.
pub struct Report {
    pub engine: &'static str,
    pub elapsed: Duration,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub log: String,
    /// The logs of BibTeX and biber, shown after the engine's.
    pub bibliography_log: String,
    pub success: bool,
    /// The positions behind the span ids on the pages' items, and the directory their
    /// relative paths start from.
    pub sources: Option<(Arc<SpanTable>, PathBuf)>,
}

/// What is made from a page for the preview.
#[derive(Clone)]
struct Prepared {
    entry: Arc<PageEntry>,
    line_boxes: LineBoxes,
}

/// Turns finished TeX runs into snapshots, reusing pages, fonts and glyph outlines
/// already prepared for earlier snapshots.
#[derive(Default)]
pub struct Pages {
    /// The fonts every published page refers to; an engine that lays out pages
    /// itself borrows it for the run, so that font ids stay stable across builds.
    pub store: FontStore,
    converter: Converter,
    preparer: Arc<Mutex<Preparer>>,
    generation: u64,
}

/// Makes from pages what the clients get, reusing what was made for earlier ones.
#[derive(Default)]
struct Preparer {
    path_cache: HashMap<(FaceId, GlyphId), Arc<str>>,
    run_cache: HashMap<u64, Weak<str>>,
    page_cache: HashMap<u64, Arc<PageEntry>>,
    /// The pages of the last build by address. Holding a page keeps its address from being
    /// used again, so an engine's page that a build took over is found without reading it.
    prepared: HashMap<usize, (Arc<Page>, Prepared)>,
    /// The pages of the build that is running or was interrupted, in the same way.
    early: HashMap<usize, (Arc<Page>, Prepared)>,
}

impl Pages {
    pub fn snapshot(&mut self, run: Result<RunResult>, previous: &Snapshot) -> Snapshot {
        self.generation += 1;
        let mut snapshot = Snapshot { generation: self.generation, ..Snapshot::default() };
        let run = match run {
            Ok(run) => run,
            Err(error) => {
                snapshot.errors = vec![format!("{error:#}")];
                snapshot.keep_pages_of(previous);
                return snapshot;
            }
        };
        snapshot.engine = "TeX Live";
        snapshot.tex_ms = millis(run.elapsed);
        snapshot.errors = run.errors.clone();
        snapshot.log_tail = run.log_tail.clone();
        snapshot.log = run.log.as_str().into();
        let Some(dvi) = run.output else {
            snapshot.errors.push("TeX produced no DVI; showing the previous build".to_string());
            snapshot.keep_pages_of(previous);
            return snapshot;
        };
        let convert_started = Instant::now();
        let conversion = match crate::convert_file(&dvi, &mut self.converter, &mut self.store) {
            Ok(c) => c,
            Err(error) => {
                snapshot.errors.push(format!("{error:#}"));
                snapshot.keep_pages_of(previous);
                return snapshot;
            }
        };
        snapshot.ok = run.success && snapshot.errors.is_empty();
        snapshot.warnings = conversion.warnings;
        let pages: Vec<Arc<Page>> = conversion.document.pages.into_iter().map(Arc::new).collect();
        self.fill(&mut snapshot, &pages);
        snapshot.source_map = Arc::new(run.source_map.unwrap_or_default());
        snapshot.convert_ms = millis(convert_started.elapsed());
        self.report(&snapshot);
        snapshot
    }

    /// A snapshot of pages an engine laid out itself, whose fonts are in [`Pages::store`].
    pub fn snapshot_of_pages(&mut self, pages: &[Arc<Page>], report: Report, previous: &Snapshot) -> Snapshot {
        self.generation += 1;
        let mut snapshot = Snapshot {
            generation: self.generation,
            engine: report.engine,
            tex_ms: millis(report.elapsed),
            ok: report.success && report.errors.is_empty(),
            log_tail: tail(&report.log, 15),
            log: (report.log + &report.bibliography_log).into(),
            errors: report.errors,
            warnings: report.warnings,
            ..Snapshot::default()
        };
        if pages.is_empty() {
            snapshot.errors.push(format!("{} shipped no pages; showing the previous build", report.engine));
            snapshot.keep_pages_of(previous);
            return snapshot;
        }
        let started = Instant::now();
        let line_boxes = self.fill(&mut snapshot, pages);
        if let Some((spans, dir)) = report.sources {
            snapshot.source_map = Arc::new(SourceMap::new(spans, Some(dir), line_boxes));
        }
        snapshot.convert_ms = millis(started.elapsed());
        self.report(&snapshot);
        snapshot
    }

    fn report(&self, snapshot: &Snapshot) {
        eprintln!(
            "fastex: build {} — {} pages, {} {:.0} ms, display list {:.1} ms{}",
            snapshot.generation,
            snapshot.pages.len(),
            snapshot.engine,
            snapshot.tex_ms,
            snapshot.convert_ms,
            if snapshot.errors.is_empty() { String::new() } else { format!(", {} errors", snapshot.errors.len()) }
        );
    }

    /// Publishes each page of the next build of `document` as soon as it is made. Clients
    /// take the latest snapshot, so pages that are ready together are sent together.
    pub fn sink(&self, document: &Path, publish: &watch::Sender<Arc<Snapshot>>) -> PageSink {
        let (document, publish, preparer) = (document.to_path_buf(), publish.clone(), self.preparer.clone());
        preparer.lock().unwrap_or_else(PoisonError::into_inner).early.clear();
        Arc::new(move |index, page, store| {
            let entry = preparer.lock().unwrap_or_else(PoisonError::into_inner).prepare_early(page, store);
            publish.send_if_modified(|shown| shown.show_early(&document, index, entry))
        })
    }

    /// Puts `pages` into `snapshot` and returns their line boxes.
    fn fill(&mut self, snapshot: &mut Snapshot, pages: &[Arc<Page>]) -> Vec<LineBoxes> {
        self.preparer.lock().unwrap_or_else(PoisonError::into_inner).fill(snapshot, pages, &self.store)
    }
}

impl Preparer {
    fn prepare_early(&mut self, page: &Arc<Page>, store: &FontStore) -> Arc<PageEntry> {
        let made = self.prepare(page, store);
        let entry = made.entry.clone();
        self.early.insert(Arc::as_ptr(page) as usize, (page.clone(), made));
        entry
    }

    fn fill(&mut self, snapshot: &mut Snapshot, pages: &[Arc<Page>], store: &FontStore) -> Vec<LineBoxes> {
        let mut page_cache = HashMap::new();
        let mut prepared = HashMap::with_capacity(pages.len());
        let mut line_boxes = Vec::with_capacity(pages.len());
        for page in pages {
            let address = Arc::as_ptr(page) as usize;
            let known = self.prepared.get(&address).or_else(|| self.early.get(&address));
            let made = known.map(|(_, known)| known.clone()).unwrap_or_else(|| self.prepare(page, store));
            let entry = made.entry.clone();
            line_boxes.push(made.line_boxes.clone());
            prepared.insert(address, (page.clone(), made));
            page_cache.insert(entry.hash, entry.clone());
            snapshot.pages.push(entry);
        }
        self.page_cache = page_cache;
        self.prepared = prepared;
        self.early.clear();
        self.run_cache.retain(|_, body| body.strong_count() > 0);
        line_boxes
    }

    fn prepare(&mut self, page: &Page, store: &FontStore) -> Prepared {
        let hash = page.content_hash();
        let line_boxes = line_boxes(page, store);
        if let Some(entry) = self.page_cache.get(&hash) {
            return Prepared { entry: entry.clone(), line_boxes };
        }
        let mut fonts = HashMap::new();
        let mut glyphs = HashMap::new();
        let mut images = HashMap::new();
        page.visit_drawn(&mut |drawn| match drawn.kind {
            DrawnKind::Glyph { font, glyph, .. } => {
                if let Some(instance) = store.font(font) {
                    fonts.insert(font, instance);
                    let key = (instance.face, glyph);
                    glyphs.entry(key).or_insert_with(|| self.glyph_path(key, store));
                }
            }
            DrawnKind::Image { image, .. } => {
                images.insert(image_id(image), image.clone());
            }
            _ => {}
        });
        let page_runs = runs(page, store);
        let entry = Arc::new(PageEntry {
            hash,
            head: page_head(page, hash, &page_runs).into(),
            runs: page_runs.iter().map(|run| (run.hash, self.run_body(page, run, store))).collect(),
            fonts: fonts.into_iter().collect(),
            glyphs: glyphs.into_iter().collect(),
            images,
        });
        Prepared { entry, line_boxes }
    }

    fn glyph_path(&mut self, (face, glyph): (FaceId, GlyphId), store: &FontStore) -> Arc<str> {
        let path = self.path_cache.entry((face, glyph));
        let read = || store.outline(face, glyph).map(|o| o.to_svg_path()).unwrap_or_default().into();
        path.or_insert_with(read).clone()
    }

    fn run_body(&mut self, page: &Page, run: &Run, store: &FontStore) -> Arc<str> {
        if let Some(body) = self.run_cache.get(&run.hash).and_then(Weak::upgrade) {
            return body;
        }
        let body = run_body(page, run, store).into();
        self.run_cache.insert(run.hash, Arc::downgrade(&body));
        body
    }
}

/// The last `lines` lines of `text`.
pub fn tail(text: &str, lines: usize) -> String {
    let last: Vec<&str> = text.lines().rev().take(lines).collect();
    last.into_iter().rev().collect::<Vec<_>>().join("\n")
}

async fn index() -> Html<&'static str> {
    Html(CLIENT_HTML)
}

async fn client_css() -> impl IntoResponse {
    ([(axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8")], CLIENT_CSS)
}

/// The client's stylesheet and scripts in one document, in load order, for hosts
/// such as an editor webview that inline them instead of fetching each.
async fn client_bundle() -> Json<serde_json::Value> {
    Json(json!({ "styles": [CLIENT_CSS], "scripts": [CANVAS_JS, CLIENT_JS] }))
}

fn javascript(source: &'static str) -> impl IntoResponse {
    ([(axum::http::header::CONTENT_TYPE, "text/javascript; charset=utf-8")], source)
}

async fn client_js() -> impl IntoResponse {
    javascript(CLIENT_JS)
}

async fn canvas_js() -> impl IntoResponse {
    javascript(CANVAS_JS)
}

async fn status(State(snapshots): State<watch::Receiver<Arc<Snapshot>>>) -> Json<serde_json::Value> {
    let s = snapshots.borrow().clone();
    Json(doc_value(&s))
}

fn doc_value(s: &Snapshot) -> serde_json::Value {
    json!({
        "t": "doc",
        "gen": s.generation,
        "ok": s.ok,
        "partial": s.is_partial(),
        "pages": s.pages.iter().map(|p| hex(p.hash)).collect::<Vec<_>>(),
        "errors": s.errors,
        "warnings": s.warnings,
        "log": s.log_tail,
        "engine": s.engine,
        "tex_ms": s.tex_ms,
        "convert_ms": s.convert_ms,
        "sync": !s.source_map.is_empty(),
        "document": s.document,
    })
}

fn forward_reply(s: &Snapshot, file: &Path, line: u32, column: Option<u32>) -> serde_json::Value {
    json!({ "t": "forward", "gen": s.generation, "targets": s.source_map.forward(file, line, column) })
}

/// The reply to a source-map query from a client, or an explanation of what is
/// wrong with it. The source of an `open` query also goes to the editor.
fn answer(
    s: &Snapshot,
    query: &serde_json::Value,
    to_editor: &Sender<FromPreview>,
) -> Result<serde_json::Value, String> {
    let int =
        |name: &str| query[name].as_i64().ok_or_else(|| format!("a {} query needs an integer `{name}`", query["t"]));
    let mut reply = match query["t"].as_str() {
        Some(kind @ ("inverse" | "open")) => {
            let page = usize::try_from(int("page")?).map_err(|_| "`page` counts from 0".to_string())?;
            let source = s.inverse(page, int("x")? as i32, int("y")? as i32);
            let reply = json!({ "t": kind, "gen": s.generation, "source": source });
            if let Some(source) = source.filter(|_| kind == "open") {
                let _ = to_editor.send(FromPreview::Clicked(source));
            }
            reply
        }
        Some("forward") => {
            let file = query["file"].as_str().ok_or("a forward query needs a `file`")?;
            let line = u32::try_from(int("line")?).map_err(|_| "`line` counts from 1".to_string())?;
            let column = query["column"].as_u64().map(|c| c as u32);
            forward_reply(s, Path::new(file), line, column)
        }
        other => return Err(format!("unknown query type {other:?}; expected \"inverse\", \"open\" or \"forward\"")),
    };
    reply["id"] = query["id"].clone();
    Ok(reply)
}

fn number<T: std::str::FromStr>(query: &HashMap<String, String>, name: &str) -> Result<T, String> {
    let value = query.get(name).ok_or_else(|| format!("missing query parameter `{name}`"))?;
    value.parse().map_err(|_| format!("query parameter `{name}` is not a number: {value:?}"))
}

async fn inverse(
    State(snapshots): State<watch::Receiver<Arc<Snapshot>>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let bad = |message: String| (axum::http::StatusCode::BAD_REQUEST, message);
    let page = number(&query, "page").map_err(bad)?;
    let x = number(&query, "x").map_err(bad)?;
    let y = number(&query, "y").map_err(bad)?;
    let s = snapshots.borrow().clone();
    Ok(Json(json!({ "t": "inverse", "gen": s.generation, "source": s.inverse(page, x, y) })))
}

async fn forward(
    State(snapshots): State<watch::Receiver<Arc<Snapshot>>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, (axum::http::StatusCode, String)> {
    let bad = |message: String| (axum::http::StatusCode::BAD_REQUEST, message);
    let file = query.get("file").ok_or_else(|| bad("missing query parameter `file`".to_string()))?;
    let line = number(&query, "line").map_err(bad)?;
    let column = query.get("column").and_then(|c| c.parse().ok());
    let s = snapshots.borrow().clone();
    Ok(Json(forward_reply(&s, Path::new(file), line, column)))
}

/// An image file the current pages draw, by the id their runs give it; PDF pages
/// are rasterised to PNG at 192 dpi.
async fn image(State(preview): State<Preview>, UrlPath(id): UrlPath<String>) -> axum::response::Response {
    let image = preview.snapshots.borrow().pages.iter().find_map(|page| page.images.get(&id).cloned());
    let Some(image) = image else {
        return (axum::http::StatusCode::NOT_FOUND, "no such image in the current pages").into_response();
    };
    let content = tokio::task::spawn_blocking(move || image_content(&image)).await;
    match content.unwrap_or_else(|error| Err(error.to_string())) {
        Ok((kind, bytes)) => ([(axum::http::header::CONTENT_TYPE, kind)], bytes).into_response(),
        Err(why) => {
            let _ = preview.to_editor.send(FromPreview::MissingPicture(why.clone()));
            (axum::http::StatusCode::UNPROCESSABLE_ENTITY, why).into_response()
        }
    }
}

/// The type and the content of an image in a format that browsers know, or why there is none.
fn image_content(image: &ImageRef) -> Result<(&'static str, Vec<u8>), String> {
    let path = &image.path;
    let read = || std::fs::read(path).map_err(|error| format!("{path} cannot be read: {error}"));
    match (image.format, &image.part) {
        (ImageFormat::Png, _) => Ok(("image/png", read()?)),
        (ImageFormat::Jpeg, _) => Ok(("image/jpeg", read()?)),
        (ImageFormat::Pdf, Some(part)) => {
            let px = |sp: i32| ((sp as f64 / fastex_display::SP_PER_INCH * 192.0).round() as u32).clamp(1, 4096);
            let pixmap = fastex_render::rasterise_pdf(path, part, px(part.width), px(part.height))?;
            Ok(("image/png", pixmap.encode_png().map_err(|error| error.to_string())?))
        }
        (ImageFormat::Pdf, None) | (ImageFormat::Jbig2, _) => Err(format!("the format of {path} is not supported")),
    }
}

async fn log(State(snapshots): State<watch::Receiver<Arc<Snapshot>>>) -> impl IntoResponse {
    let log = snapshots.borrow().log.clone();
    ([(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], log.to_string())
}

async fn websocket(headers: HeaderMap, ws: WebSocketUpgrade, State(preview): State<Preview>) -> Response {
    if is_from_another_website(&headers) {
        return (StatusCode::FORBIDDEN, "only the preview's own page may connect").into_response();
    }
    ws.on_upgrade(move |socket| serve_client(socket, preview))
}

/// Browsers let any website open a WebSocket to a local server, and name the website
/// in `Origin`. Editor webviews have origins that are not websites.
fn is_from_another_website(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else { return false };
    let Ok(origin) = origin.to_str() else { return true };
    if origin == "null" {
        return true;
    }
    let host = headers.get(header::HOST).and_then(|host| host.to_str().ok());
    let website = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"));
    website.is_some_and(|website| Some(website) != host)
}

/// What one client holds. After each `doc` message both sides forget the pages
/// that the document no longer lists and the runs those pages no longer use.
#[derive(Default)]
struct ClientState {
    fonts: HashSet<FontId>,
    glyphs: HashSet<(FaceId, GlyphId)>,
    pages: HashSet<u64>,
    runs: HashSet<u64>,
}

impl ClientState {
    fn messages_for(&mut self, snapshot: &Snapshot) -> Vec<String> {
        let mut messages = Vec::new();
        let new_pages: Vec<&Arc<PageEntry>> = snapshot.pages.iter().filter(|p| !self.pages.contains(&p.hash)).collect();
        let mut fonts = Vec::new();
        let mut glyphs = Vec::new();
        for page in &new_pages {
            for &(font, f) in &page.fonts {
                if self.fonts.insert(font) {
                    fonts.push(json!([font.0, f.face.0, f.matrix[0], f.matrix[1], f.matrix[2], f.matrix[3]]));
                }
            }
            for &(key, ref path) in &page.glyphs {
                if self.glyphs.insert(key) {
                    glyphs.push(json!([key.0.0, key.1.0, &**path]));
                }
            }
        }
        if !fonts.is_empty() {
            messages.push(json!({"t": "fonts", "fonts": fonts}).to_string());
        }
        if !glyphs.is_empty() {
            messages.push(json!({"t": "glyphs", "glyphs": glyphs}).to_string());
        }
        for page in new_pages {
            if self.pages.insert(page.hash) {
                messages.push(self.page_message(page));
            }
        }
        messages.push(doc_value(snapshot).to_string());
        if !snapshot.is_partial() {
            self.pages = snapshot.pages.iter().map(|p| p.hash).collect();
            self.runs = snapshot.pages.iter().flat_map(|p| p.runs.iter().map(|&(run, _)| run)).collect();
        }
        messages
    }

    fn page_message(&mut self, page: &PageEntry) -> String {
        let mut message = String::with_capacity(page.head.len() + 64);
        message.push_str(&page.head);
        message.push_str(r#","defs":{"#);
        let mut first = true;
        for &(run, ref body) in &page.runs {
            if !self.runs.insert(run) {
                continue;
            }
            if !first {
                message.push(',');
            }
            first = false;
            let _ = write!(message, r#""{}":{body}"#, hex(run));
        }
        message.push_str("}}");
        message
    }
}

async fn serve_client(mut socket: WebSocket, preview: Preview) {
    let Preview { mut snapshots, mut cue, to_editor } = preview;
    cue.mark_unchanged();
    let mut reveal_due = true;
    let mut state = ClientState::default();
    let mut shown: Arc<Snapshot> = Arc::default();
    loop {
        let snapshot = snapshots.borrow_and_update().clone();
        if snapshot.generation > 0 || !snapshot.pages.is_empty() {
            let mut messages = Vec::new();
            let wanted = cue.borrow().clone();
            if !Arc::ptr_eq(&snapshot, &shown) {
                messages = state.messages_for(&snapshot);
                let has_ended = snapshot.generation != shown.generation;
                reveal_due |= has_ended && wanted.as_ref().is_some_and(|cue| cue.is_newer_than(&shown));
                shown = snapshot;
            }
            if std::mem::take(&mut reveal_due) {
                messages.extend(wanted.and_then(|cue| cue.message(&shown)));
            }
            for message in messages {
                if socket.send(Message::Text(message.into())).await.is_err() {
                    return;
                }
            }
        }
        tokio::select! {
            changed = snapshots.changed() => if changed.is_err() { return },
            changed = cue.changed() => match changed {
                Ok(()) => reveal_due = true,
                Err(_) => return,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(Message::Text(text))) => {
                    let reply = match serde_json::from_str(&text) {
                        Ok(query) => answer(&shown, &query, &to_editor).unwrap_or_else(|error| json!({ "t": "error", "error": error })),
                        Err(error) => json!({ "t": "error", "error": format!("a query must be JSON: {error}") }),
                    };
                    if socket.send(Message::Text(reply.to_string().into())).await.is_err() {
                        return;
                    }
                }
                Some(Ok(_)) => {}
            },
        }
    }
}

pub async fn bind(port: u16) -> Result<tokio::net::TcpListener> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    tokio::net::TcpListener::bind(address).await.with_context(|| format!("cannot listen on {address}"))
}

/// Serves the viewer page and pushes every snapshot and cue published on `preview`
/// to connected clients.
pub async fn serve(listener: tokio::net::TcpListener, preview: Preview) -> Result<()> {
    let app = Router::new()
        .route("/", get(index))
        .route("/client.css", get(client_css))
        .route("/client.json", get(client_bundle))
        .route("/client.js", get(client_js))
        .route("/canvas.js", get(canvas_js))
        .route("/ws", get(websocket))
        .route("/status", get(status))
        .route("/log", get(log))
        .route("/inverse", get(inverse))
        .route("/forward", get(forward))
        .route("/image/{id}", get(image))
        .with_state(preview);
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastex_display::graphics::{Canvas, user_to_device};
    use fastex_display::spans::SourceSpan;

    #[test]
    fn only_the_previews_own_page_and_editors_may_connect() {
        let from = |origin: Option<&str>| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, "127.0.0.1:4000".parse().unwrap());
            if let Some(origin) = origin {
                headers.insert(header::ORIGIN, origin.parse().unwrap());
            }
            is_from_another_website(&headers)
        };
        assert!(!from(None));
        assert!(!from(Some("http://127.0.0.1:4000")));
        assert!(!from(Some("vscode-webview://0a1b2c")));
        assert!(from(Some("https://example.org")));
        assert!(from(Some("http://127.0.0.1:5000")));
        assert!(from(Some("null")));
    }

    #[test]
    fn a_position_is_shown_again_until_the_pages_hold_its_text() {
        let snapshot = |generation, buffers| Snapshot { generation, buffers, ..Snapshot::default() };
        let source = SourceLocation { file: PathBuf::from("/doc/main.tex"), line: 1, column: None };
        let cue = Cue::new(Revealed { source, generation: 7 }, &snapshot(3, 5));
        assert!(cue.is_newer_than(&snapshot(3, 5)), "the snapshot shown when the position arrived");
        assert!(cue.is_newer_than(&snapshot(4, 6)), "a build that was already running");
        assert!(!cue.is_newer_than(&snapshot(5, 7)));
    }

    #[test]
    fn a_page_that_a_build_took_over_is_not_read_again_and_follows_its_moved_source() {
        let page = |shift: i32, spans: &mut SpanTable| {
            let file = spans.file(Path::new("/doc/main.tex"));
            let mut page = Page::new(6_000_000, 6_000_000);
            let mut canvas = Canvas::new(page.height, user_to_device());
            canvas.rule(&mut page, shift, 0, 200_000, 100_000, false);
            for item in &mut page.items {
                item.span = Some(spans.push(SourceSpan { file, line: 7, column: Some(0) }));
            }
            Arc::new(page)
        };
        let report = |spans: &SpanTable| Report {
            engine: "fastex",
            elapsed: Duration::ZERO,
            errors: Vec::new(),
            warnings: Vec::new(),
            log: String::new(),
            bibliography_log: String::new(),
            success: true,
            sources: Some((Arc::new(spans.clone()), PathBuf::from("/doc"))),
        };
        let line = |s: &Snapshot, page| s.source_map.inverse(page, 0, 0).map(|source| source.line);
        let mut spans = SpanTable::default();
        let (first, second) = (page(0, &mut spans), page(1, &mut spans));
        let mut pages = Pages::default();
        let before = pages.snapshot_of_pages(&[first, second.clone()], report(&spans), &Snapshot::default());
        assert_eq!(line(&before, 1), Some(7));

        let mut moved = SpanTable::default();
        let edited = page(2, &mut moved);
        let file = moved.file(Path::new("/doc/main.tex"));
        moved.push(SourceSpan { file, line: 8, column: Some(0) });
        let after = pages.snapshot_of_pages(&[edited, second], report(&moved), &before);
        let boxes = |s: &Snapshot, page: usize| s.source_map.pages()[page].clone();
        assert!(Arc::ptr_eq(&boxes(&before, 1), &boxes(&after, 1)), "the page was read again");
        assert!(!Arc::ptr_eq(&boxes(&before, 0), &boxes(&after, 0)));
        assert_eq!([0, 1].map(|page| line(&after, page)), [Some(7), Some(8)]);
        assert_eq!(pages.preparer.lock().unwrap().prepared.len(), 2, "pages of earlier builds are let go");
    }

    #[test]
    fn graphics_go_to_the_client_as_vectors() {
        let mut page = Page::new(6_000_000, 6_000_000);
        let mut canvas = Canvas::new(page.height, user_to_device());
        canvas.translate_sp(1_000_000, 1_000_000);
        canvas.rule(&mut page, 0, 0, 200_000, 100_000, false);
        canvas.set_resources(b"/ExtGState <</half <</ca .5>>>>");
        canvas.run(&mut page, b"q 0 0 20 20 re W n 1 0 0 RG 2 w 0 0 m 30 30 l S Q /half gs 0 0 1 rg 5 5 10 10 re f");
        let store = FontStore::new();
        let bodies: Vec<serde_json::Value> = runs(&page, &store)
            .iter()
            .map(|run| serde_json::from_str(&run_body(&page, run, &store)).unwrap())
            .collect();
        let vectors: Vec<&serde_json::Value> = bodies.iter().flat_map(|r| r["vectors"].as_array().unwrap()).collect();
        assert_eq!(vectors.len(), 2);
        let stroke = &vectors[0][0];
        assert_eq!(stroke["stroke"]["c"], "#ff0000");
        assert_eq!(stroke["clips"].as_array().unwrap().len(), 1);
        assert_eq!(vectors[1][0]["fill"], false);
        assert_eq!([&stroke["fo"], &vectors[1][0]["fo"]], [&json!(null), &json!(0.5)]);
    }
}
