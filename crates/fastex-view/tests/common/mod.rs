#![allow(dead_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

pub const BUILD_WAIT: Duration = Duration::from_secs(if cfg!(debug_assertions) { 600 } else { 60 });

/// Longer than any pause between the builds that follow an edit.
pub const QUIET: Duration = Duration::from_millis(1500);

pub struct Server {
    child: Child,
    stdin: ChildStdin,
    incoming: mpsc::Receiver<Value>,
    next_id: i64,
    pub logs: Vec<String>,
    /// What `window/showMessage` told the user.
    pub shown: Vec<String>,
    pub diagnostics: HashMap<String, Value>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.parse::<usize>().ok();
        }
    }
    let mut body = vec![0; length?];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

impl Server {
    pub fn start(root: &Path, initialization_options: Value) -> (Server, String) {
        Server::start_with(root, initialization_options, &[])
    }

    pub fn start_with(root: &Path, initialization_options: Value, args: &[&str]) -> (Server, String) {
        let verify = std::env::var("FASTEX_VERIFY_INCREMENTAL").unwrap_or_else(|_| "1".into());
        Server::start_in(root, initialization_options, args, &[("FASTEX_VERIFY_INCREMENTAL", &verify)], false)
    }

    /// Starts the server with `path` as its `PATH`.
    pub fn start_with_path(root: &Path, initialization_options: Value, path: &str) -> (Server, String) {
        Server::start_in(root, initialization_options, &[], &[("PATH", path)], false)
    }

    /// Starts the server for an editor that takes `window/showDocument` requests.
    pub fn start_showing_documents(root: &Path, initialization_options: Value, args: &[&str]) -> (Server, String) {
        Server::start_in(root, initialization_options, args, &[], true)
    }

    /// Starts the server without checking incremental builds against builds from
    /// scratch, for measuring how long builds take.
    pub fn start_unverified(root: &Path, initialization_options: Value) -> (Server, String) {
        Server::start_in(root, initialization_options, &[], &[("FASTEX_VERIFY_INCREMENTAL", "0")], false)
    }

    /// As [`Server::start_unverified`], for counting work: how much there is does not
    /// depend on how long anything takes. Without `catch_up`, the engine stops once the
    /// pages are ready.
    pub fn start_counted(root: &Path, initialization_options: Value, catch_up: bool) -> (Server, String) {
        let catch_up = if catch_up { "1" } else { "0" };
        let variables =
            [("FASTEX_VERIFY_INCREMENTAL", "0"), ("FASTEX_MARK_SPACING", "2"), ("FASTEX_CATCH_UP", catch_up)];
        Server::start_in(root, initialization_options, &[], &variables, false)
    }

    fn start_in(
        root: &Path,
        initialization_options: Value,
        args: &[&str],
        variables: &[(&str, &str)],
        shows_documents: bool,
    ) -> (Server, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fastex"))
            .arg("lsp")
            .arg("--stdio")
            .args(args)
            .env("FASTEX_VERIFY_INCREMENTAL", "1")
            .env("FASTEX_FORMAT_CACHE", Path::new(env!("CARGO_TARGET_TMPDIR")).join("formats"))
            .envs(variables.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("fastex binary starts");
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                eprintln!("[fastex] {line}");
            }
        });
        let (tx, incoming) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(message) = read_message(&mut stdout) {
                if tx.send(message).is_err() {
                    return;
                }
            }
        });
        let mut server = Server {
            child,
            stdin,
            incoming,
            next_id: 1,
            logs: Vec::new(),
            shown: Vec::new(),
            diagnostics: HashMap::new(),
        };
        let root_uri = uri(root);
        let result = server.request(
            "initialize",
            json!({
                "processId": null,
                "rootUri": root_uri,
                "capabilities": {
                    "general": {"positionEncodings": ["utf-16"], "markdown": {"parser": "marked"}},
                    "textDocument": {
                        "completion": {"completionItem": {"snippetSupport": true}},
                        "signatureHelp": {"signatureInformation": {"parameterInformation": {"labelOffsetSupport": true}}},
                    },
                    "window": {"showDocument": {"support": shows_documents}},
                },
                "initializationOptions": initialization_options,
            }),
        );
        let capabilities = &result["capabilities"];
        if initialization_options["languageFeatures"] == json!(false) {
            assert_eq!(
                capabilities.as_object().unwrap().keys().collect::<Vec<_>>(),
                ["positionEncoding", "textDocumentSync"],
                "with the language features off only document synchronisation is advertised: {capabilities}"
            );
        } else {
            assert_eq!(capabilities["hoverProvider"], true, "the language features are on: {capabilities}");
        }
        assert_eq!(capabilities["textDocumentSync"]["change"], 2);
        server.notify("initialized", json!({}));
        let logged = server.wait_for_log("fastex: preview at ");
        let url = server.request("fastex/preview", json!(null))["url"].as_str().unwrap().to_string();
        assert!(logged.ends_with(&url), "{logged} names {url}");
        (server, url)
    }

    pub fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stdin.flush().unwrap();
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let reply = self.request_reply(method, params);
        assert!(reply.get("error").is_none(), "{method} failed: {reply}");
        reply["result"].clone()
    }

    /// The whole reply to a request, error included.
    pub fn request_reply(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.next_message();
            if message["id"] == id && message.get("method").is_none() {
                return message;
            }
            if message["method"] == "textDocument/publishDiagnostics" {
                self.diagnostics.insert(
                    message["params"]["uri"].as_str().unwrap().to_string(),
                    message["params"]["diagnostics"].clone(),
                );
            }
        }
    }

    /// Waits until the server has published diagnostics after a build of
    /// `generation` documents' worth of changes, and returns those for `path`.
    pub fn wait_for_diagnostics(&mut self, path: &Path) -> Value {
        loop {
            let message = self.next_message();
            if message["method"] == "textDocument/publishDiagnostics" {
                let at = message["params"]["uri"].as_str().unwrap().to_string();
                self.diagnostics.insert(at.clone(), message["params"]["diagnostics"].clone());
                if at == uri(path) {
                    return message["params"]["diagnostics"].clone();
                }
            }
        }
    }

    /// Waits for the next build's language index.
    pub fn wait_for_index(&mut self) {
        loop {
            let message = self.next_message();
            if message["method"] == "window/logMessage"
                && message["params"]["message"].as_str().is_some_and(|m| m.starts_with("fastex: language index"))
            {
                return;
            }
            if message["method"] == "textDocument/publishDiagnostics" {
                self.diagnostics.insert(
                    message["params"]["uri"].as_str().unwrap().to_string(),
                    message["params"]["diagnostics"].clone(),
                );
            }
        }
    }

    pub fn next_message(&mut self) -> Value {
        let message = self
            .incoming
            .recv_timeout(BUILD_WAIT)
            .unwrap_or_else(|_| panic!("the server says nothing within {BUILD_WAIT:?}"));
        if message["method"] == "window/logMessage" {
            let text = message["params"]["message"].as_str().unwrap().to_string();
            eprintln!("[log] {text}");
            self.logs.push(text);
        }
        self.note_shown(&message);
        message
    }

    fn note_shown(&mut self, message: &Value) {
        if message["method"] == "window/showMessage" {
            self.shown.push(message["params"]["message"].as_str().unwrap().to_string());
        }
    }

    pub fn wait_for_log(&mut self, prefix: &str) -> String {
        if let Some(found) = self.logs.iter().find(|l| l.starts_with(prefix)) {
            return found.clone();
        }
        loop {
            let message = self.next_message();
            if message["method"] == "window/logMessage" {
                let text = message["params"]["message"].as_str().unwrap();
                if text.starts_with(prefix) {
                    return text.to_string();
                }
            }
        }
    }

    /// Reads what the server has sent until it has been quiet for a moment, so
    /// that the log of a build whose pages just arrived is in [`Server::logs`]:
    /// the server logs a build after publishing its pages.
    pub fn drain_logs(&mut self) {
        self.drain_for(Duration::from_millis(300));
    }

    /// Reads what the server has sent until it has been quiet for `quiet`.
    pub fn drain_for(&mut self, quiet: Duration) {
        while let Ok(message) = self.incoming.recv_timeout(quiet) {
            self.note_shown(&message);
            match message["method"].as_str() {
                Some("window/logMessage") => {
                    let text = message["params"]["message"].as_str().unwrap().to_string();
                    eprintln!("[log] {text}");
                    self.logs.push(text);
                }
                Some("textDocument/publishDiagnostics") => {
                    let at = message["params"]["uri"].as_str().unwrap().to_string();
                    self.diagnostics.insert(at, message["params"]["diagnostics"].clone());
                }
                _ => {}
            }
        }
    }

    /// Waits until the text of `path` as it is now has been built and no further build
    /// is wanted: only then does the server answer a request for formatting.
    pub fn wait_until_built(&mut self, path: &Path) {
        let options = json!({"tabSize": 4, "insertSpaces": true});
        self.request_reply("textDocument/formatting", json!({"textDocument": {"uri": uri(path)}, "options": options}));
    }

    /// Waits for the server to send a request of this kind.
    pub fn wait_for_request(&mut self, method: &str) -> Value {
        loop {
            let message = self.next_message();
            if message["method"] == method {
                return message;
            }
        }
    }

    /// The methods of what the server sends until it has been quiet for a moment.
    pub fn drain_methods(&mut self) -> Vec<String> {
        let mut methods = Vec::new();
        while let Ok(message) = self.incoming.recv_timeout(Duration::from_millis(500)) {
            methods.extend(message["method"].as_str().map(str::to_string));
        }
        methods
    }

    /// Asks the preview to show a position.
    pub fn reveal(&mut self, path: &Path, line: u32, character: u32) {
        self.notify(
            "fastex/reveal",
            json!({"textDocument": {"uri": uri(path)}, "position": {"line": line, "character": character}}),
        );
    }

    pub fn open(&mut self, path: &Path, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri(path), "languageId": "latex", "version": 1, "text": text}}),
        );
    }

    pub fn change(&mut self, path: &Path, version: i32, changes: Value) {
        self.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri(path), "version": version}, "contentChanges": changes}),
        );
    }

    pub fn process_id(&self) -> u32 {
        self.child.id()
    }

    pub fn shutdown(mut self) {
        self.request("shutdown", json!(null));
        self.notify("exit", json!(null));
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = self.child.try_wait() {
                assert!(status.success(), "fastex lsp exits cleanly: {status}");
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("fastex lsp did not exit after shutdown");
    }
}

pub fn uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

pub fn insert(line: u32, character: u32, text: &str) -> Value {
    json!([{"range": {"start": {"line": line, "character": character}, "end": {"line": line, "character": character}}, "text": text}])
}

/// The preview server's reply to a request for `path`, with its headers.
pub async fn get(url: &str, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let address = url.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!("GET /{path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await.unwrap();
    String::from_utf8_lossy(&reply).into_owned()
}

pub type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Mirrors what the viewer holds: page messages refer to runs by hash, and only the
/// runs the client lacks come with a page, in its `defs`.
pub struct Preview {
    socket: Socket,
    pub generation: u64,
    pub pages: Vec<String>,
    pub page_messages: usize,
    page_store: HashMap<String, Value>,
    runs: HashMap<String, Value>,
    fonts: HashMap<u64, Value>,
    glyphs: HashMap<(u64, u64), String>,
    pub sent: Vec<Value>,
    /// The `reveal` messages received and not yet taken by [`Preview::next_reveal`].
    pub reveals: VecDeque<Value>,
}

impl Preview {
    pub async fn connect(url: &str) -> Preview {
        let address = url.trim_start_matches("http://").trim_end_matches('/');
        let (socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws")).await.unwrap();
        Preview {
            socket,
            generation: 0,
            pages: Vec::new(),
            page_messages: 0,
            page_store: HashMap::new(),
            runs: HashMap::new(),
            fonts: HashMap::new(),
            glyphs: HashMap::new(),
            sent: Vec::new(),
            reveals: VecDeque::new(),
        }
    }

    /// Waits for the next build to reach the viewer and returns its `doc` message.
    pub async fn next_build(&mut self) -> Value {
        self.sent.clear();
        let before = self.generation;
        loop {
            let doc = self.next_doc().await;
            if self.generation > before {
                return doc;
            }
        }
    }

    /// Waits for the next `doc` message, which may show pages of a build that is running.
    pub async fn next_doc(&mut self) -> Value {
        loop {
            let next = tokio::time::timeout(BUILD_WAIT, self.socket.next())
                .await
                .unwrap_or_else(|_| panic!("no preview update within {BUILD_WAIT:?}"));
            let Some(Ok(Message::Text(text))) = next else { panic!("socket closed early: {next:?}") };
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["t"] == "reveal" {
                self.reveals.push_back(value.clone());
            }
            if value["t"] == "fonts" {
                for font in value["fonts"].as_array().unwrap() {
                    self.fonts.insert(font[0].as_u64().unwrap(), font.clone());
                }
            }
            if value["t"] == "glyphs" {
                for glyph in value["glyphs"].as_array().unwrap() {
                    let key = (glyph[0].as_u64().unwrap(), glyph[1].as_u64().unwrap());
                    self.glyphs.insert(key, glyph[2].as_str().unwrap().to_string());
                }
            }
            if value["t"] == "page" {
                self.page_messages += 1;
                for (key, body) in value["defs"].as_object().unwrap() {
                    self.runs.insert(key.clone(), body.clone());
                }
                for run in value["runs"].as_array().unwrap() {
                    let key = run[0].as_str().unwrap();
                    assert!(self.runs.contains_key(key), "page uses run {key} it never sent");
                }
                self.page_store.insert(value["hash"].as_str().unwrap().to_string(), value.clone());
                self.sent.push(value.clone());
            }
            if value["t"] == "doc" {
                self.generation = value["gen"].as_u64().unwrap();
                self.pages =
                    value["pages"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_string()).collect();
                if value["partial"] == true {
                    return value;
                }
                self.page_store.retain(|h, _| self.pages.contains(h));
                let used: HashSet<String> = self
                    .page_store
                    .values()
                    .flat_map(|p| p["runs"].as_array().unwrap().iter())
                    .map(|r| r[0].as_str().unwrap().to_string())
                    .collect();
                self.runs.retain(|k, _| used.contains(k));
                return value;
            }
        }
    }

    /// The addresses of the images on the pages.
    pub fn images(&self) -> Vec<String> {
        let vectors = self.runs.values().flat_map(|run| run["vectors"].as_array().unwrap());
        let drawn = vectors.flat_map(|vectors| vectors.as_array().unwrap());
        drawn.filter_map(|vector| Some(format!("image/{}", vector["image"][0].as_str()?))).collect()
    }

    /// Every item the client would draw on the page, at its place on the page, with
    /// glyphs named by their outline and font matrix rather than by ids, which
    /// depend on the order a server met the fonts in.
    pub fn drawn(&self, index: usize) -> Vec<String> {
        let page = &self.page_store[&self.pages[index]];
        let mut drawn = vec![format!("page {} x {}", page["w"], page["h"])];
        for (body, ox, oy) in self.resolved(index) {
            let (ox, oy) = (ox.as_i64().unwrap(), oy.as_i64().unwrap());
            let colors = body["colors"].as_array().unwrap();
            let items = body["items"].as_array().unwrap();
            let mut i = 0;
            while i < items.len() {
                let field = |k: usize| items[i + k].as_i64().unwrap();
                if field(0) == 0 {
                    let font = &self.fonts[&(field(1) as u64)];
                    let face = font[1].as_u64().unwrap();
                    let outline = &self.glyphs[&(face, field(2) as u64)];
                    drawn.push(format!(
                        "glyph {} {} {} {} {} at {},{} in {}",
                        outline,
                        font[2],
                        font[3],
                        font[4],
                        font[5],
                        ox + field(3),
                        oy + field(4),
                        colors[field(5) as usize]
                    ));
                } else {
                    drawn.push(format!(
                        "box {} at {},{} size {}x{} in {}",
                        field(0),
                        ox + field(1),
                        oy + field(2),
                        field(3),
                        field(4),
                        colors[field(5) as usize]
                    ));
                }
                i += 6;
            }
        }
        drawn
    }

    /// Whether two drawn items (see [`Preview::drawn`]) agree, with every integer
    /// position and size within `tolerance` sp: pdfTeX's PDF mode places items at
    /// positions rounded once more than DVI's, so pages from fastex's PDF mode and
    /// TeX Live's DVI differ by a few sp.
    pub fn same_drawn_item(a: &str, b: &str, tolerance: i64) -> bool {
        let (a, b): (Vec<&str>, Vec<&str>) =
            (a.split(&[' ', ',', 'x'][..]).collect(), b.split(&[' ', ',', 'x'][..]).collect());
        a.len() == b.len()
            && a.iter().zip(&b).all(|(x, y)| match (x.parse::<i64>(), y.parse::<i64>()) {
                (Ok(x), Ok(y)) => (x - y).abs() <= tolerance,
                _ => x == y,
            })
    }

    /// The middle of the first occurrence of `word` in the text layer of page
    /// `index`, in sp from the page's top-left corner, placed as the client
    /// stretches each text span over its width.
    pub fn word_center(&self, index: usize, word: &str) -> Option<(i64, i64)> {
        for (body, ox, oy) in self.resolved(index) {
            for span in body["text"].as_array().unwrap() {
                let text = span[3].as_str().unwrap();
                let Some(at) = text.find(word) else { continue };
                let chars = text.chars().count() as f64;
                let before = text[..at].chars().count() as f64;
                let middle = before + word.chars().count() as f64 / 2.0;
                let x = ox.as_i64().unwrap()
                    + span[0].as_i64().unwrap()
                    + (span[4].as_f64().unwrap() * middle / chars) as i64;
                let y = oy.as_i64().unwrap() + span[1].as_i64().unwrap() - span[2].as_i64().unwrap() / 3;
                return Some((x, y));
            }
        }
        None
    }

    /// The strings of the text layer of page `index`, one per text span.
    pub fn texts(&self, index: usize) -> Vec<String> {
        let mut texts = Vec::new();
        for (body, _, _) in self.resolved(index) {
            for span in body["text"].as_array().unwrap() {
                texts.push(span[3].as_str().unwrap().to_string());
            }
        }
        texts
    }

    /// Sends a source-map query and returns the reply that carries its id.
    pub async fn query(&mut self, mut query: Value) -> Value {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        query["id"] = json!(id);
        self.socket.send(Message::Text(query.to_string().into())).await.unwrap();
        loop {
            let next =
                tokio::time::timeout(Duration::from_secs(10), self.socket.next()).await.expect("a reply within 10 s");
            let Some(Ok(Message::Text(text))) = next else { panic!("socket closed early: {next:?}") };
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["t"] == "reveal" {
                self.reveals.push_back(value.clone());
            }
            if value["id"] == json!(id) || value["t"] == "error" {
                return value;
            }
        }
    }

    /// The next `reveal` message, which must arrive before any new pages.
    pub async fn next_reveal(&mut self) -> Value {
        if let Some(reveal) = self.reveals.pop_front() {
            return reveal;
        }
        let next =
            tokio::time::timeout(Duration::from_secs(10), self.socket.next()).await.expect("a reveal within 10 s");
        let Some(Ok(Message::Text(text))) = next else { panic!("socket closed early: {next:?}") };
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["t"], "reveal", "{value}");
        value
    }

    /// The page's runs with their content, as the client would draw them.
    pub fn resolved(&self, index: usize) -> Vec<(Value, Value, Value)> {
        self.page_store[&self.pages[index]]["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (self.runs[r[0].as_str().unwrap()].clone(), r[1].clone(), r[2].clone()))
            .collect()
    }
}

pub fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    write(&root, files);
    (dir, root)
}

pub fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// The text of all pages without spaces, which depend on how runs are split.
pub fn text(preview: &Preview) -> String {
    let pages = (0..preview.pages.len()).flat_map(|i| preview.texts(i));
    pages.collect::<String>().split_whitespace().collect()
}

pub fn assert_exact(doc: &Value) {
    let errors = doc["errors"].to_string();
    assert!(!errors.contains("differs from a build from scratch"), "{errors}");
}

/// Waits for the build whose pages contain every one of `wanted`, and returns the
/// number of builds it took.
pub async fn until(preview: &mut Preview, wanted: &[&str]) -> usize {
    let deadline = Instant::now() + BUILD_WAIT;
    for builds in 1.. {
        let doc = preview.next_build().await;
        assert_exact(&doc);
        let shown = text(preview);
        if wanted.iter().all(|w| shown.contains(w)) {
            return builds;
        }
        assert!(Instant::now() < deadline, "no build shows {wanted:?}; the last shows {shown}");
    }
    unreachable!()
}

/// Waits until the preview shows all of `words`, on pages of a running build if need be.
pub async fn until_shown(preview: &mut Preview, words: &[&str]) {
    while !words.iter().all(|w| text(preview).contains(w)) {
        preview.next_doc().await;
    }
}

/// Waits until no more builds arrive and returns how many did.
pub async fn until_quiet(preview: &mut Preview) -> usize {
    let mut builds = 0;
    while let Ok(doc) = tokio::time::timeout(QUIET, preview.next_build()).await {
        assert_exact(&doc);
        builds += 1;
        assert!(builds < 20, "the builds do not stop");
    }
    builds
}

pub async fn open(root: &Path, options: Value) -> (Server, Preview, PathBuf) {
    let (mut server, url) = Server::start(root, options);
    let preview = Preview::connect(&url).await;
    let main = root.join("main.tex");
    server.open(&main, &std::fs::read_to_string(&main).unwrap());
    (server, preview, main)
}
