//! The live view: rebuilds on source changes and pushes pages to browsers over a
//! WebSocket. A page is a list of placed runs (see [`fastex_display::runs`]), each
//! named by the hash of its position-independent content. Each connection tracks
//! which fonts, glyph outlines, runs and pages its client holds, so a rebuild sends
//! only the runs that are new; a client keeps the DOM of every run it already shows
//! and only moves it.
//!
//! The same socket carries source-map queries from the client. Each carries an
//! `id` that its reply repeats:
//!
//! - `{"t":"inverse","id":1,"page":0,"x":…,"y":…}`, a point on a page in sp,
//!   answers `{"t":"inverse","id":1,"gen":…,"source":{"file":…,"line":…,"column":…}}`
//!   or `"source":null`;
//! - `{"t":"forward","id":2,"file":…,"line":…,"column":…}` answers
//!   `{"t":"forward","id":2,"gen":…,"targets":[{"page":0,"x":…,"y":…,"w":…,"h":…}]}`.
//!
//! Lines count from 1 and columns are byte offsets counted from 0, or null.
//! `/inverse?page=&x=&y=` and `/forward?file=&line=&column=` answer the same over
//! HTTP.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, Query, State};
use axum::response::{Html, IntoResponse, Json};
use axum::routing::get;
use fastex_display::graphics::{Affine, Drawn, DrawnKind, FillRule, ImageFormat, ImageRef, TransformIndex};
use fastex_display::runs::{Run, runs};
use fastex_display::shading::GradientKind;
use fastex_display::{ClipIndex, Color, FaceId, FontId, FontInstance, GlyphId, GlyphSource, Item, ItemKind, Page};
use fastex_dvi::Converter;
use fastex_font::FontStore;
use notify::{RecursiveMode, Watcher};
use serde_json::json;
use tokio::sync::watch;

use crate::engine::{Engine, Format, Output, RunResult};
use crate::sourcemap::SourceMap;

const CLIENT_HTML: &str = include_str!("client.html");
const CLIENT_CSS: &str = include_str!("client.css");
const CLIENT_JS: &str = include_str!("client.js");
const CANVAS_JS: &str = include_str!("canvas.js");

struct PageEntry {
    hash: u64,
    head: Arc<str>,
    runs: Vec<u64>,
    fonts: Vec<FontId>,
    glyphs: Vec<(FaceId, GlyphId)>,
    images: Vec<(String, ImageRef)>,
}

#[derive(Default)]
pub struct Snapshot {
    generation: u64,
    ok: bool,
    errors: Vec<String>,
    warnings: Vec<String>,
    log_tail: String,
    log: Arc<str>,
    engine: &'static str,
    pages: Vec<Arc<PageEntry>>,
    fonts: HashMap<FontId, FontInstance>,
    glyph_paths: HashMap<(FaceId, GlyphId), Arc<str>>,
    run_bodies: HashMap<u64, Arc<str>>,
    images: HashMap<String, ImageRef>,
    tex_ms: f64,
    convert_ms: f64,
    source_map: Arc<SourceMap>,
    document: Option<PathBuf>,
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

    /// Names the document the snapshot shows, which clients use to remember
    /// their place in it.
    pub fn with_document(mut self, document: &Path) -> Snapshot {
        self.document = Some(document.to_path_buf());
        self
    }

    fn keep_pages_of(&mut self, previous: &Snapshot) {
        self.pages = previous.pages.clone();
        self.source_map = previous.source_map.clone();
        self.fonts = previous.fonts.clone();
        self.glyph_paths = previous.glyph_paths.clone();
        self.run_bodies = previous.run_bodies.clone();
        self.images = previous.images.clone();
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
        && matches!(item.kind, ItemKind::Glyph { .. } | ItemKind::Rule { .. } | ItemKind::Placeholder { .. })
}

/// A drawn item for the client: `m` maps its local coordinates (sp, or big points
/// y up for paths) to sp from the run's origin.
fn vector(drawn: &Drawn, origin: (i32, i32)) -> serde_json::Value {
    let shift = Affine::translate(-origin.0 as f64, -origin.1 as f64);
    let matrix = |m: &Affine| shift.then(m).0.map(|v| (v * 1e4).round() / 1e4);
    let clips: Vec<serde_json::Value> = drawn
        .clips
        .iter()
        .map(|c| json!({"d": c.shape.to_svg_path(), "m": matrix(&c.matrix), "eo": c.rule == FillRule::EvenOdd}))
        .collect();
    let mut v = json!({"m": matrix(&drawn.matrix), "f": css(drawn.color), "clips": clips});
    let o = v.as_object_mut().unwrap();
    match drawn.kind {
        DrawnKind::Glyph { font, glyph } => {
            o.insert("glyph".into(), json!([font.0, glyph.0]));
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
        DrawnKind::Shape(shape) => {
            o.insert("d".into(), json!(shape.to_svg_path()));
            o.insert("fill".into(), json!(shape.fill.map(|r| r == FillRule::EvenOdd)));
            if let Some(st) = &shape.stroke {
                o.insert(
                    "stroke".into(),
                    json!({"c": css(st.color), "w": st.width, "cap": st.cap, "join": st.join,
                           "ml": st.miter_limit, "dash": st.dash, "off": st.dash_phase}),
                );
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

fn run_body(page: &Page, run: &Run) -> String {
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
            vectors.push(serde_json::Value::Array(page.drawn_item(item).iter().map(|d| vector(d, (ox, oy))).collect()));
            continue;
        }
        let _ = match item.kind {
            ItemKind::Glyph { font, glyph, x, y } => {
                write!(items, "0,{},{},{},{},{c}", font.0, glyph.0, x - ox, y - oy)
            }
            ItemKind::Rule {
                x,
                y,
                width,
                height,
            } => write!(items, "1,{},{},{width},{height},{c}", x - ox, y - oy),
            ItemKind::Placeholder {
                x,
                y,
                width,
                height,
            } => write!(items, "2,{},{},{width},{height},{c}", x - ox, y - oy),
            ItemKind::Path { .. } | ItemKind::Image { .. } | ItemKind::Group { .. } => {
                unreachable!("paths, images and groups are sent as vectors")
            }
        };
    }
    let colors: Vec<String> = palette.into_iter().map(css).collect();
    let text: Vec<serde_json::Value> = run
        .text
        .iter()
        .map(|span| json!([span.dx, span.dy, span.size, span.text, span.width]))
        .collect();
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
        let _ = write!(
            placed,
            r#"["{}",{},{}]"#,
            hex(run.hash),
            run.origin.0,
            run.origin.1
        );
    }
    format!(
        r#"{{"t":"page","hash":"{}","w":{},"h":{},"bg":{},"runs":[{placed}]"#,
        hex(hash),
        page.width,
        page.height,
        page.background
            .map_or("null".to_string(), |c| format!("\"{}\"", css(c))),
    )
}

/// What a finished run reports besides its pages.
pub struct Report {
    pub engine: &'static str,
    pub elapsed: Duration,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub log: String,
    pub success: bool,
    pub source_map: Option<SourceMap>,
}

/// Turns finished TeX runs into snapshots, reusing pages, fonts and glyph outlines
/// already prepared for earlier snapshots.
#[derive(Default)]
pub struct Pages {
    /// The fonts every published page refers to; an engine that lays out pages
    /// itself borrows it for the run, so that font ids stay stable across builds.
    pub store: FontStore,
    converter: Converter,
    path_cache: HashMap<(FaceId, GlyphId), Arc<str>>,
    run_cache: HashMap<u64, Arc<str>>,
    page_cache: HashMap<u64, Arc<PageEntry>>,
    generation: u64,
}

struct Builder {
    engine: Engine,
    pages: Pages,
    inputs: HashSet<PathBuf>,
    fingerprints: HashMap<PathBuf, Fingerprint>,
}

type Fingerprint = Option<(std::time::SystemTime, u64)>;

fn fingerprint(path: &Path) -> Fingerprint {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

impl Builder {
    fn build(&mut self, previous: &Snapshot) -> Snapshot {
        let watched_dir = self
            .engine
            .source
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        self.fingerprints = self
            .inputs
            .iter()
            .chain(std::iter::once(&self.engine.source))
            .filter(|p| p.starts_with(&watched_dir))
            .map(|p| (p.clone(), fingerprint(p)))
            .collect();
        let run = self.engine.run(Output::Dvi);
        let source = self.engine.source.clone();
        if let Ok(run) = &run
            && !run.inputs.is_empty()
        {
            self.inputs = run.inputs.iter().cloned().collect();
        }
        self.pages.snapshot(run, previous).with_document(&source)
    }
}

impl Pages {
    pub fn snapshot(&mut self, run: Result<RunResult>, previous: &Snapshot) -> Snapshot {
        self.generation += 1;
        let mut snapshot = Snapshot {
            generation: self.generation,
            ..Snapshot::default()
        };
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
            snapshot
                .errors
                .push("TeX produced no DVI; showing the previous build".to_string());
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
        self.fill(&mut snapshot, &conversion.document.pages);
        snapshot.source_map = Arc::new(run.source_map.unwrap_or_default());
        snapshot.convert_ms = millis(convert_started.elapsed());
        self.report(&snapshot);
        snapshot
    }

    /// A snapshot of pages an engine laid out itself, whose fonts are in [`Pages::store`].
    pub fn snapshot_of_pages<P: Borrow<Page>>(&mut self, pages: &[P], report: Report, previous: &Snapshot) -> Snapshot {
        self.generation += 1;
        let mut snapshot = Snapshot {
            generation: self.generation,
            engine: report.engine,
            tex_ms: millis(report.elapsed),
            ok: report.success && report.errors.is_empty(),
            log_tail: tail(&report.log, 15),
            log: report.log.into(),
            errors: report.errors,
            warnings: report.warnings,
            ..Snapshot::default()
        };
        if pages.is_empty() {
            snapshot
                .errors
                .push(format!("{} shipped no pages; showing the previous build", report.engine));
            snapshot.keep_pages_of(previous);
            return snapshot;
        }
        let started = Instant::now();
        self.fill(&mut snapshot, pages);
        snapshot.source_map = Arc::new(report.source_map.unwrap_or_default());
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
            if snapshot.errors.is_empty() {
                String::new()
            } else {
                format!(", {} errors", snapshot.errors.len())
            }
        );
    }

    fn fill<P: Borrow<Page>>(&mut self, snapshot: &mut Snapshot, pages: &[P]) {
        let mut page_cache = HashMap::new();
        let mut run_cache = HashMap::new();
        for page in pages {
            let page = page.borrow();
            let hash = page.content_hash();
            let entry = match self.page_cache.get(&hash) {
                Some(entry) => entry.clone(),
                None => {
                    let mut fonts = HashSet::new();
                    let mut glyphs = HashSet::new();
                    let mut images = HashMap::new();
                    for drawn in page.drawn() {
                        match drawn.kind {
                            DrawnKind::Glyph { font, glyph } => {
                                fonts.insert(font);
                                if let Some(instance) = self.store.font(font) {
                                    glyphs.insert((instance.face, glyph));
                                }
                            }
                            DrawnKind::Image { image, .. } => {
                                images.insert(image_id(image), image.clone());
                            }
                            _ => {}
                        }
                    }
                    let page_runs = runs(page, &self.store);
                    for run in &page_runs {
                        if !self.run_cache.contains_key(&run.hash) {
                            self.run_cache.insert(run.hash, run_body(page, run).into());
                        }
                    }
                    Arc::new(PageEntry {
                        hash,
                        head: page_head(page, hash, &page_runs).into(),
                        runs: page_runs.iter().map(|r| r.hash).collect(),
                        fonts: fonts.into_iter().collect(),
                        glyphs: glyphs.into_iter().collect(),
                        images: images.into_iter().collect(),
                    })
                }
            };
            for &run in &entry.runs {
                if let Some(body) = self.run_cache.get(&run) {
                    run_cache.insert(run, body.clone());
                }
            }
            for &font in &entry.fonts {
                if let Some(instance) = self.store.font(font) {
                    snapshot.fonts.insert(font, instance);
                }
            }
            for &key in &entry.glyphs {
                let path = self
                    .path_cache
                    .entry(key)
                    .or_insert_with(|| {
                        self.store
                            .outline(key.0, key.1)
                            .map(|o| o.to_svg_path())
                            .unwrap_or_default()
                            .into()
                    })
                    .clone();
                snapshot.glyph_paths.insert(key, path);
            }
            for (id, image) in &entry.images {
                snapshot.images.insert(id.clone(), image.clone());
            }
            page_cache.insert(hash, entry.clone());
            snapshot.pages.push(entry);
        }
        self.page_cache = page_cache;
        snapshot.run_bodies = run_cache.clone();
        self.run_cache = run_cache;
    }
}

/// The last `lines` lines of `text`.
pub fn tail(text: &str, lines: usize) -> String {
    let last: Vec<&str> = text.lines().rev().take(lines).collect();
    last.into_iter().rev().collect::<Vec<_>>().join("\n")
}

impl Builder {
    fn is_relevant(&self, path: &Path) -> bool {
        if path.starts_with(&self.engine.out_dir) {
            return false;
        }
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(seen) = self.fingerprints.get(&path) {
            return *seen != fingerprint(&path);
        }
        if path == self.engine.source || self.inputs.contains(&path) {
            return true;
        }
        self.inputs.is_empty()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e, "tex" | "sty" | "cls" | "bib" | "bst" | "def"))
    }
}

fn build_loop(
    mut builder: Builder,
    changes: mpsc::Receiver<PathBuf>,
    publish: watch::Sender<Arc<Snapshot>>,
) {
    let mut current = Arc::new(builder.build(&Snapshot::default()));
    let _ = publish.send(current.clone());
    while let Ok(path) = changes.recv() {
        if !builder.is_relevant(&path) {
            continue;
        }
        std::thread::sleep(Duration::from_millis(25));
        while changes.try_recv().is_ok() {}
        current = Arc::new(builder.build(&current));
        let _ = publish.send(current.clone());
    }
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
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        source,
    )
}

async fn client_js() -> impl IntoResponse {
    javascript(CLIENT_JS)
}

async fn canvas_js() -> impl IntoResponse {
    javascript(CANVAS_JS)
}

async fn status(
    State(snapshots): State<watch::Receiver<Arc<Snapshot>>>,
) -> Json<serde_json::Value> {
    let s = snapshots.borrow().clone();
    Json(doc_value(&s))
}

fn doc_value(s: &Snapshot) -> serde_json::Value {
    json!({
        "t": "doc",
        "gen": s.generation,
        "ok": s.ok,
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

fn inverse_reply(s: &Snapshot, page: usize, x: i32, y: i32) -> serde_json::Value {
    json!({ "t": "inverse", "gen": s.generation, "source": s.source_map.inverse(page, x, y) })
}

fn forward_reply(s: &Snapshot, file: &Path, line: u32, column: Option<u32>) -> serde_json::Value {
    json!({ "t": "forward", "gen": s.generation, "targets": s.source_map.forward(file, line, column) })
}

/// The reply to a source-map query from a client, or an explanation of what is
/// wrong with it.
fn answer(s: &Snapshot, query: &serde_json::Value) -> Result<serde_json::Value, String> {
    let int =
        |name: &str| query[name].as_i64().ok_or_else(|| format!("a {} query needs an integer `{name}`", query["t"]));
    let mut reply = match query["t"].as_str() {
        Some("inverse") => {
            let page = usize::try_from(int("page")?).map_err(|_| "`page` counts from 0".to_string())?;
            inverse_reply(s, page, int("x")? as i32, int("y")? as i32)
        }
        Some("forward") => {
            let file = query["file"].as_str().ok_or("a forward query needs a `file`")?;
            let line = u32::try_from(int("line")?).map_err(|_| "`line` counts from 1".to_string())?;
            let column = query["column"].as_u64().map(|c| c as u32);
            forward_reply(s, Path::new(file), line, column)
        }
        other => return Err(format!("unknown query type {other:?}; expected \"inverse\" or \"forward\"")),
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
    Ok(Json(inverse_reply(&s, page, x, y)))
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
async fn image(
    State(snapshots): State<watch::Receiver<Arc<Snapshot>>>,
    UrlPath(id): UrlPath<String>,
) -> axum::response::Response {
    let image = snapshots.borrow().images.get(&id).cloned();
    let Some(image) = image else {
        return (axum::http::StatusCode::NOT_FOUND, "no such image in the current pages").into_response();
    };
    let body = tokio::task::spawn_blocking(move || match image.format {
        ImageFormat::Png => std::fs::read(&image.path).ok().map(|b| ("image/png", b)),
        ImageFormat::Jpeg => std::fs::read(&image.path).ok().map(|b| ("image/jpeg", b)),
        ImageFormat::Pdf => {
            let px = |sp: u32| ((sp as f64 / fastex_display::SP_PER_INCH * 192.0).round() as u32).clamp(1, 4096);
            let pixmap = fastex_render::rasterise_pdf(&image, px(image.pixel_width), px(image.pixel_height))?;
            pixmap.encode_png().ok().map(|b| ("image/png", b))
        }
        ImageFormat::Jbig2 => None,
    })
    .await
    .ok()
    .flatten();
    match body {
        Some((kind, bytes)) => ([(axum::http::header::CONTENT_TYPE, kind)], bytes).into_response(),
        None => (axum::http::StatusCode::UNPROCESSABLE_ENTITY, "the image cannot be shown").into_response(),
    }
}

async fn log(State(snapshots): State<watch::Receiver<Arc<Snapshot>>>) -> impl IntoResponse {
    let log = snapshots.borrow().log.clone();
    (
        [(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        log.to_string(),
    )
}

async fn websocket(
    ws: WebSocketUpgrade,
    State(snapshots): State<watch::Receiver<Arc<Snapshot>>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| serve_client(socket, snapshots))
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
        let new_pages: Vec<&Arc<PageEntry>> = snapshot
            .pages
            .iter()
            .filter(|p| !self.pages.contains(&p.hash))
            .collect();
        let mut fonts = Vec::new();
        let mut glyphs = Vec::new();
        for page in &new_pages {
            for &font in &page.fonts {
                if self.fonts.insert(font)
                    && let Some(f) = snapshot.fonts.get(&font)
                {
                    fonts.push(json!([
                        font.0,
                        f.face.0,
                        f.matrix[0],
                        f.matrix[1],
                        f.matrix[2],
                        f.matrix[3]
                    ]));
                }
            }
            for &key in &page.glyphs {
                if self.glyphs.insert(key) {
                    let path = snapshot.glyph_paths.get(&key).map_or("", |p| p.as_ref());
                    glyphs.push(json!([key.0.0, key.1.0, path]));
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
                messages.push(self.page_message(page, snapshot));
            }
        }
        messages.push(doc_value(snapshot).to_string());
        self.pages = snapshot.pages.iter().map(|p| p.hash).collect();
        self.runs = snapshot
            .pages
            .iter()
            .flat_map(|p| p.runs.iter().copied())
            .collect();
        messages
    }

    fn page_message(&mut self, page: &PageEntry, snapshot: &Snapshot) -> String {
        let mut message = String::with_capacity(page.head.len() + 64);
        message.push_str(&page.head);
        message.push_str(r#","defs":{"#);
        let mut first = true;
        for &run in &page.runs {
            if !self.runs.insert(run) {
                continue;
            }
            let Some(body) = snapshot.run_bodies.get(&run) else {
                continue;
            };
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

async fn serve_client(mut socket: WebSocket, mut snapshots: watch::Receiver<Arc<Snapshot>>) {
    let mut state = ClientState::default();
    let mut shown: Arc<Snapshot> = Arc::default();
    loop {
        let snapshot = snapshots.borrow_and_update().clone();
        if snapshot.generation > 0 && snapshot.generation != shown.generation {
            for message in state.messages_for(&snapshot) {
                if socket.send(Message::Text(message.into())).await.is_err() {
                    return;
                }
            }
            shown = snapshot;
        }
        tokio::select! {
            changed = snapshots.changed() => if changed.is_err() { return },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(Message::Text(text))) => {
                    let reply = match serde_json::from_str(&text) {
                        Ok(query) => answer(&shown, &query).unwrap_or_else(|error| json!({ "t": "error", "error": error })),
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

pub fn run(source: &Path, format: Option<Format>, port: u16, out_dir: PathBuf) -> Result<()> {
    let engine = Engine::new(source, format, out_dir)?;
    eprintln!(
        "fastex: {} as {:?}, TeX output in {}",
        engine.source.display(),
        engine.format,
        engine.out_dir.display()
    );
    let watch_dir = engine
        .source
        .parent()
        .context("source file has no parent directory")?
        .to_path_buf();
    let (change_tx, change_rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event {
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            for path in event.paths {
                let _ = change_tx.send(path);
            }
        }
    })
    .context("cannot start the file watcher")?;
    watcher
        .watch(&watch_dir, RecursiveMode::Recursive)
        .with_context(|| format!("cannot watch {}", watch_dir.display()))?;
    let (publish, snapshots) = watch::channel(Arc::new(Snapshot::default()));
    let builder = Builder {
        engine,
        pages: Pages::default(),
        inputs: HashSet::new(),
        fingerprints: HashMap::new(),
    };
    std::thread::spawn(move || build_loop(builder, change_rx, publish));
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async move {
        let listener = bind(port).await?;
        eprintln!("fastex: serving http://{}", listener.local_addr()?);
        serve(listener, snapshots).await?;
        drop(watcher);
        Ok(())
    })
}

pub async fn bind(port: u16) -> Result<tokio::net::TcpListener> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("cannot listen on {address}"))
}

/// Serves the viewer page and pushes every snapshot published on `snapshots` to
/// connected clients.
pub async fn serve(
    listener: tokio::net::TcpListener,
    snapshots: watch::Receiver<Arc<Snapshot>>,
) -> Result<()> {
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
        .with_state(snapshots);
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastex_display::graphics::{Canvas, user_to_device};

    #[test]
    fn graphics_go_to_the_client_as_vectors() {
        let mut page = Page::new(6_000_000, 6_000_000);
        let mut canvas = Canvas::new(page.height, user_to_device());
        canvas.translate_sp(1_000_000, 1_000_000);
        canvas.rule(&mut page, 0, 0, 200_000, 100_000, false);
        canvas.run(&mut page, b"q 0 0 20 20 re W n 1 0 0 RG 2 w 0 0 m 30 30 l S Q 0 0 1 rg 5 5 10 10 re f");
        let store = FontStore::new();
        let bodies: Vec<serde_json::Value> =
            runs(&page, &store).iter().map(|run| serde_json::from_str(&run_body(&page, run)).unwrap()).collect();
        let vectors: Vec<&serde_json::Value> =
            bodies.iter().flat_map(|r| r["vectors"].as_array().unwrap()).collect();
        assert_eq!(vectors.len(), 2);
        let stroke = &vectors[0][0];
        assert_eq!(stroke["stroke"]["c"], "#ff0000");
        assert_eq!(stroke["clips"].as_array().unwrap().len(), 1);
        assert_eq!(vectors[1][0]["fill"], false);
    }
}
