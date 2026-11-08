use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

struct Server {
    child: Child,
    stdin: ChildStdin,
    incoming: mpsc::Receiver<Value>,
    next_id: i64,
    logs: Vec<String>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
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
    fn start(root: &Path, initialization_options: Value) -> (Server, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fastex"))
            .arg("lsp")
            .arg("--stdio")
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
        };
        let root_uri = uri(root);
        let result = server.request(
            "initialize",
            json!({
                "processId": null,
                "rootUri": root_uri,
                "capabilities": {"general": {"positionEncodings": ["utf-16"]}},
                "initializationOptions": initialization_options,
            }),
        );
        let capabilities = &result["capabilities"];
        assert_eq!(
            capabilities.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["positionEncoding", "textDocumentSync"],
            "only document synchronisation is advertised: {capabilities}"
        );
        assert_eq!(capabilities["textDocumentSync"]["change"], 2);
        server.notify("initialized", json!({}));
        let logged = server.wait_for_log("fastex: preview at ");
        let url = server.request("fastex/preview", json!(null))["url"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(logged.ends_with(&url), "{logged} names {url}");
        (server, url)
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.next_message();
            if message["id"] == id && message.get("method").is_none() {
                assert!(message.get("error").is_none(), "{method} failed: {message}");
                return message["result"].clone();
            }
        }
    }

    fn next_message(&mut self) -> Value {
        let message = self
            .incoming
            .recv_timeout(Duration::from_secs(60))
            .expect("the server says something within 60 s");
        if message["method"] == "window/logMessage" {
            let text = message["params"]["message"].as_str().unwrap().to_string();
            eprintln!("[log] {text}");
            self.logs.push(text);
        }
        message
    }

    fn wait_for_log(&mut self, prefix: &str) -> String {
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

    fn drain_logs(&mut self) {
        while let Ok(message) = self.incoming.try_recv() {
            if message["method"] == "window/logMessage" {
                let text = message["params"]["message"].as_str().unwrap().to_string();
                eprintln!("[log] {text}");
                self.logs.push(text);
            }
        }
    }

    fn open(&mut self, path: &Path, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri(path), "languageId": "latex", "version": 1, "text": text}}),
        );
    }

    fn change(&mut self, path: &Path, version: i32, changes: Value) {
        self.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri(path), "version": version}, "contentChanges": changes}),
        );
    }

    fn shutdown(mut self) {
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

fn uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

fn insert(line: u32, character: u32, text: &str) -> Value {
    json!([{"range": {"start": {"line": line, "character": character}, "end": {"line": line, "character": character}}, "text": text}])
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Mirrors what the viewer holds: page messages refer to runs by hash, and only the
/// runs the client lacks come with a page, in its `defs`.
struct Preview {
    socket: Socket,
    generation: u64,
    pages: Vec<String>,
    page_messages: usize,
    page_store: HashMap<String, Value>,
    runs: HashMap<String, Value>,
    sent: Vec<Value>,
}

impl Preview {
    async fn connect(url: &str) -> Preview {
        let address = url.trim_start_matches("http://").trim_end_matches('/');
        let (socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}/ws"))
            .await
            .unwrap();
        Preview {
            socket,
            generation: 0,
            pages: Vec::new(),
            page_messages: 0,
            page_store: HashMap::new(),
            runs: HashMap::new(),
            sent: Vec::new(),
        }
    }

    /// Waits for the next build to reach the viewer and returns its `doc` message.
    async fn next_build(&mut self) -> Value {
        self.sent.clear();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(60), self.socket.next())
                .await
                .expect("a preview update within 60 s");
            let Some(Ok(Message::Text(text))) = next else {
                panic!("socket closed early: {next:?}")
            };
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["t"] == "page" {
                self.page_messages += 1;
                for (key, body) in value["defs"].as_object().unwrap() {
                    self.runs.insert(key.clone(), body.clone());
                }
                for run in value["runs"].as_array().unwrap() {
                    let key = run[0].as_str().unwrap();
                    assert!(
                        self.runs.contains_key(key),
                        "page uses run {key} it never sent"
                    );
                }
                self.page_store
                    .insert(value["hash"].as_str().unwrap().to_string(), value.clone());
                self.sent.push(value.clone());
            }
            if value["t"] == "doc" {
                self.pages = value["pages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|h| h.as_str().unwrap().to_string())
                    .collect();
                self.page_store.retain(|h, _| self.pages.contains(h));
                let used: HashSet<String> = self
                    .page_store
                    .values()
                    .flat_map(|p| p["runs"].as_array().unwrap().iter())
                    .map(|r| r[0].as_str().unwrap().to_string())
                    .collect();
                self.runs.retain(|k, _| used.contains(k));
                if value["gen"].as_u64().unwrap() > self.generation {
                    self.generation = value["gen"].as_u64().unwrap();
                    return value;
                }
            }
        }
    }

    /// The page's runs with their content, as the client would draw them.
    fn resolved(&self, index: usize) -> Vec<(Value, Value, Value)> {
        self.page_store[&self.pages[index]]["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    self.runs[r[0].as_str().unwrap()].clone(),
                    r[1].clone(),
                    r[2].clone(),
                )
            })
            .collect()
    }
}

const MAIN: &str = r"\documentclass{article}
\begin{document}
First page text that stays the same.
\newpage
\input{chapter}
\end{document}
";

const CHAPTER: &str = "Second page, as saved on disk.\n";

#[tokio::test(flavor = "multi_thread")]
async fn unsaved_edits_reach_the_preview() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("main.tex");
    let chapter = root.join("sections").join("chapter.tex");
    std::fs::create_dir_all(chapter.parent().unwrap()).unwrap();
    std::fs::write(&main, MAIN.replace("chapter", "sections/chapter")).unwrap();
    std::fs::write(&chapter, CHAPTER).unwrap();
    let main_text = MAIN.replace("chapter", "sections/chapter");

    let (mut server, url) = Server::start(&root, json!({"debounceMs": 30}));
    let mut preview = Preview::connect(&url).await;

    server.open(&main, &main_text);
    let doc = preview.next_build().await;
    assert_eq!(doc["errors"], json!([]), "{doc}");
    assert_eq!(preview.pages.len(), 2, "{doc}");
    let saved = preview.pages.clone();

    server.open(&chapter, CHAPTER);
    server.change(
        &chapter,
        2,
        insert(1, 0, "\\newpage\nA third page, never saved.\n"),
    );
    preview.next_build().await;
    if preview.pages.len() == 2 {
        preview.next_build().await;
    }
    assert_eq!(preview.pages.len(), 3, "the unsaved buffer adds a page");
    assert_eq!(preview.pages[0], saved[0], "page 1 is untouched");
    assert_eq!(
        std::fs::read_to_string(&chapter).unwrap(),
        CHAPTER,
        "nothing is written to the project"
    );

    let before = preview.page_messages;
    server.change(
        &chapter,
        3,
        json!([{"range": {"start": {"line": 0, "character": 14}, "end": {"line": 0, "character": 30}}, "text": "edited in the buffer."}]),
    );
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 3);
    assert_ne!(preview.pages[1], saved[1], "page 2 shows the buffer");
    assert_eq!(
        preview.page_messages - before,
        1,
        "only the changed page is sent"
    );

    server.change(
        &main,
        2,
        json!([{"text": main_text.replace("\\newpage\n", "")}]),
    );
    preview.next_build().await;
    assert_eq!(
        preview.pages.len(),
        2,
        "a full-text change to the main file"
    );

    server.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": uri(&chapter)}}),
    );
    preview.next_build().await;
    assert_eq!(
        preview.pages.len(),
        1,
        "closing falls back to the saved chapter"
    );

    server.change(&main, 3, json!([{"text": main_text}]));
    preview.next_build().await;
    assert_eq!(preview.pages, saved, "back to the saved document");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn newer_edits_supersede_a_running_build() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("slow.tex");
    let text = r"\documentclass{article}
\begin{document}
\count255=0
\loop\ifnum\count255<4000 Filler text for a slow build. \advance\count255 by 1 \repeat
VERSION
\end{document}
";
    std::fs::write(&main, text).unwrap();
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 10}));
    let mut preview = Preview::connect(&url).await;
    server.open(&main, text);
    preview.next_build().await;

    server.change(&main, 2, insert(4, 0, "first "));
    tokio::time::sleep(Duration::from_millis(60)).await;
    server.change(&main, 3, insert(4, 0, "second "));
    preview.next_build().await;
    server.drain_logs();
    assert!(
        server
            .logs
            .iter()
            .any(|l| l.starts_with("fastex: superseded a build")),
        "the first edit's build was cancelled: {:?}",
        server.logs
    );
    let built = server
        .logs
        .iter()
        .filter(|l| l.starts_with("fastex: built "))
        .count();
    assert_eq!(
        built, 2,
        "only the opening and the latest edit finish building"
    );
    server.shutdown();
}

fn distinct_runs(page: &Value) -> usize {
    page["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[0].as_str().unwrap())
        .collect::<HashSet<_>>()
        .len()
}

fn paragraphs(marker: &str) -> String {
    let mut text = String::from("\\documentclass{article}\n\\begin{document}\n");
    for i in 0..8 {
        let word = if i == 3 { marker } else { "steady" };
        text.push_str(&format!(
            "Paragraph {i} is {word} filler whose lines are set by \\TeX\\ in the usual way, long enough to wrap over several lines of the page so that edits can shift what follows it.\n\n"
        ));
    }
    text.push_str("\\end{document}\n");
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_arrive_as_run_diffs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = root.join("runs.tex");
    let text = paragraphs("steady");
    std::fs::write(&main, &text).unwrap();
    let (mut server, url) = Server::start(&root, json!({"debounceMs": 10}));
    let mut preview = Preview::connect(&url).await;
    server.open(&main, &text);
    preview.next_build().await;
    assert_eq!(preview.pages.len(), 1);
    let first = preview.sent[0].clone();
    let total = first["runs"].as_array().unwrap().len();
    assert_eq!(
        first["defs"].as_object().unwrap().len(),
        distinct_runs(&first),
        "the first page arrives whole"
    );
    assert!(total > 20, "one run per line: {total}");

    let edits = [
        ("a word that keeps the line count", paragraphs("sturdy")),
        (
            "a word that adds a line",
            paragraphs("steady and, after this edit, noticeably longer and wordier"),
        ),
    ];
    for (version, (what, edited)) in edits.into_iter().enumerate() {
        server.change(&main, version as i32 + 2, json!([{"text": edited}]));
        preview.next_build().await;
        assert_eq!(preview.sent.len(), 1, "{what}: one page message");
        let message = &preview.sent[0];
        let runs = distinct_runs(message);
        let defs = message["defs"].as_object().unwrap().len();
        eprintln!("{what}: {defs} of {runs} distinct runs sent");
        assert!(
            defs * 4 < runs,
            "{what}: a diff, not the whole page ({defs} of {runs} runs sent)"
        );

        let mut fresh = Preview::connect(&url).await;
        fresh.next_build().await;
        assert_eq!(fresh.pages, preview.pages);
        assert_eq!(
            fresh.sent[0]["defs"].as_object().unwrap().len(),
            distinct_runs(&fresh.sent[0]),
            "a new client gets every run"
        );
        assert_eq!(
            preview.resolved(0),
            fresh.resolved(0),
            "{what}: the patched page equals a fresh one"
        );
    }
    server.shutdown();
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index]
}

async fn measure(document: &str, line: u32, debounce_ms: u64, edits: usize) -> (f64, f64) {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .canonicalize()
        .unwrap();
    let path = corpus.join(document);
    let text = std::fs::read_to_string(&path).unwrap();
    let (mut server, url) = Server::start(&corpus, json!({"debounceMs": debounce_ms}));
    let mut preview = Preview::connect(&url).await;
    server.open(&path, &text);
    preview.next_build().await;
    let mut latencies = Vec::new();
    for edit in 0..edits {
        let started = Instant::now();
        server.change(&path, edit as i32 + 2, insert(line, 0, "x"));
        let doc = preview.next_build().await;
        latencies.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(doc["pages"].as_array().is_some_and(|p| !p.is_empty()));
    }
    server.drain_logs();
    server.shutdown();
    latencies.sort_by(f64::total_cmp);
    (percentile(&latencies, 0.5), percentile(&latencies, 0.95))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measures latency; run with --ignored --nocapture"]
async fn edit_to_page_latency() {
    for (document, line) in [("latex-ams.tex", 6), ("plain.tex", 5)] {
        for debounce_ms in [80, 0] {
            let (p50, p95) = measure(document, line, debounce_ms, 50).await;
            println!(
                "{document}, debounce {debounce_ms} ms: edit→page p50 {p50:.0} ms, p95 {p95:.0} ms over 50 edits"
            );
        }
    }
}
