use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const DOCUMENT: &str = r"\documentclass{article}
\begin{document}
First page text that stays the same.
\newpage
Second page, version ONE.
\end{document}
";

fn start_viewer(source: &std::path::Path, out_dir: &std::path::Path) -> (KillOnDrop, u16) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fastex"))
        .args(["view", "--port", "0", "--out-dir"])
        .arg(out_dir)
        .arg(source)
        .stderr(Stdio::piped())
        .spawn()
        .expect("fastex binary starts");
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("[viewer] {line}");
            if let Some(port) = line
                .rsplit_once("http://127.0.0.1:")
                .map(|(_, p)| p.trim().to_string())
            {
                let _ = tx.send(port.parse::<u16>().unwrap());
            }
        }
    });
    let port = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("viewer reports its port");
    (KillOnDrop(child), port)
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn messages_until_doc(socket: &mut Socket) -> Vec<Value> {
    let mut messages = Vec::new();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(60), socket.next())
            .await
            .expect("a message within 60 s");
        let Some(Ok(Message::Text(text))) = next else {
            panic!("socket closed early: {next:?}")
        };
        let value: Value = serde_json::from_str(&text).unwrap();
        let done = value["t"] == "doc";
        messages.push(value);
        if done {
            return messages;
        }
    }
}

fn of_type<'a>(messages: &'a [Value], kind: &str) -> Vec<&'a Value> {
    messages.iter().filter(|m| m["t"] == kind).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn pushes_only_changed_pages_after_an_edit() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("doc.tex");
    std::fs::write(&source, DOCUMENT).unwrap();
    let out_dir = dir.path().join("out");
    let (_viewer, port) = start_viewer(&source, &out_dir);

    let html = reqwest_free_get(port, "/").await;
    assert!(html.contains("client.js"), "client page is served");
    let script = reqwest_free_get(port, "/client.js").await;
    assert!(
        script.contains("text/javascript") && script.contains("svgInk"),
        "client script is served"
    );
    let bundle = reqwest_free_get(port, "/client.json").await;
    assert!(
        bundle.contains("application/json") && bundle.contains(r#""styles":"#) && bundle.contains("svgInk"),
        "the inlinable client is served"
    );

    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/ws"))
        .await
        .unwrap();
    let first = messages_until_doc(&mut socket).await;
    let doc = of_type(&first, "doc")[0];
    let hashes: Vec<String> = doc["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h.as_str().unwrap().to_string())
        .collect();
    assert_eq!(hashes.len(), 2, "two pages: {doc}");
    assert_eq!(of_type(&first, "page").len(), 2);
    let first_glyphs: usize = of_type(&first, "glyphs")
        .iter()
        .map(|m| m["glyphs"].as_array().unwrap().len())
        .sum();
    assert!(first_glyphs > 20);

    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::write(
        &source,
        DOCUMENT.replace("version ONE", "version TWO, edited"),
    )
    .unwrap();
    let mut second = Vec::new();
    for _ in 0..3 {
        second.extend(messages_until_doc(&mut socket).await);
        let doc = *of_type(&second, "doc").last().unwrap();
        if doc["pages"][1] != hashes[1].as_str() {
            break;
        }
    }
    let doc = *of_type(&second, "doc").last().unwrap();
    let new_hashes: Vec<String> = doc["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h.as_str().unwrap().to_string())
        .collect();
    assert_eq!(new_hashes[0], hashes[0], "page 1 is unchanged");
    assert_ne!(new_hashes[1], hashes[1], "page 2 changed");
    let pages = of_type(&second, "page");
    assert_eq!(pages.len(), 1, "only the changed page is sent");
    assert_eq!(pages[0]["hash"], new_hashes[1]);
    let sent_runs = pages[0]["defs"].as_object().unwrap().len();
    let page_runs = pages[0]["runs"].as_array().unwrap().len();
    assert!(
        sent_runs < page_runs,
        "only the edited line's run is sent: {sent_runs} of {page_runs}"
    );
    let new_glyphs: Vec<&Value> = of_type(&second, "glyphs")
        .iter()
        .flat_map(|m| m["glyphs"].as_array().unwrap())
        .collect();
    assert!(
        new_glyphs.len() < 10,
        "only glyphs not sent before: {new_glyphs:?}"
    );
    assert!(of_type(&second, "fonts").is_empty(), "no new fonts");
}

async fn reqwest_free_get(port: u16, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut body = String::new();
    stream.read_to_string(&mut body).await.unwrap();
    body
}
