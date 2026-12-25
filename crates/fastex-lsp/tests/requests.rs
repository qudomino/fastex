use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use fastex_lsp::{BuildOutcome, Builder, Cancel, Options, Pdf, PdfMaker, Project, Settings, serve};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

const MAIN: &str = "/nowhere/main.tex";
const DEBOUNCE: Duration = Duration::from_millis(200);

/// Reports the text of each build and makes nothing of it.
struct Texts(Sender<Arc<str>>);

impl Builder for Texts {
    fn build(&mut self, project: &Project, _: &dyn Fn() -> Cancel) -> BuildOutcome {
        self.0.send(project.buffers[Path::new(MAIN)].clone()).unwrap();
        BuildOutcome::Built("nothing".to_string())
    }
}

struct NoPdf;

impl PdfMaker for NoPdf {
    fn make(&self, _: &Path, _: &Settings, _: &dyn Fn() -> bool) -> anyhow::Result<Pdf> {
        unreachable!("no test asks for a PDF")
    }
}

/// A server that can be held up while messages reach it.
struct Server {
    client: Connection,
    release: Sender<()>,
    held: Receiver<()>,
    built: Receiver<Arc<str>>,
}

impl Server {
    fn start() -> Server {
        let (client, connection) = Connection::memory();
        let (release, released) = crossbeam_channel::unbounded();
        let (holding, held) = crossbeam_channel::unbounded();
        let (texts, built) = crossbeam_channel::unbounded();
        let options = Options {
            debounce: DEBOUNCE,
            settings: Settings::default(),
            preview_url: String::new(),
            clicked: crossbeam_channel::never(),
            reveal: Box::new(move |_| {
                holding.send(()).unwrap();
                released.recv().unwrap();
            }),
            pdf: Arc::new(NoPdf),
        };
        std::thread::spawn(move || serve(connection, Texts(texts), options).unwrap());
        let server = Server { client, release, held, built };
        server.request(0, "initialize", json!({"capabilities": {}}));
        server.answer(0);
        server.notify("initialized", json!({}));
        server
    }

    /// Lets the server act on `messages` only once it could read all of them.
    fn at_once(&self, messages: impl FnOnce(&Server)) {
        self.notify("fastex/reveal", json!(null));
        self.held.recv().unwrap();
        messages(self);
        self.notify("the last of them", json!(null));
        while !self.client.sender.is_empty() {
            std::thread::yield_now();
        }
        self.release.send(()).unwrap();
    }

    fn notify(&self, method: &str, params: Value) {
        self.client.sender.send(Notification::new(method.to_string(), params).into()).unwrap();
    }

    fn request(&self, id: i32, method: &str, params: Value) {
        self.client.sender.send(Request::new(id.into(), method.to_string(), params).into()).unwrap();
    }

    fn open(&self, text: &str) {
        let document = json!({"uri": uri(), "languageId": "latex", "version": 1, "text": text});
        self.notify("textDocument/didOpen", json!({"textDocument": document}));
    }

    fn change(&self, version: i32, text: &str) {
        let document = json!({"uri": uri(), "version": version});
        self.notify("textDocument/didChange", json!({"textDocument": document, "contentChanges": [{"text": text}]}));
    }

    fn ask_for_tokens(&self, id: i32) {
        self.request(id, "textDocument/semanticTokens/full", json!({"textDocument": {"uri": uri()}}));
    }

    fn cancel(&self, id: i32) {
        self.notify("$/cancelRequest", json!({"id": id}));
    }

    fn answer(&self, id: i32) -> Response {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match self.client.receiver.recv_deadline(deadline).expect("the server answers") {
                Message::Response(response) if response.id == RequestId::from(id) => return response,
                _ => {}
            }
        }
    }

    /// The lines on which the answer to the request `id` has tokens, from 0.
    fn lines_with_tokens(&self, id: i32) -> Vec<u64> {
        let tokens = self.answer(id).response_result.expect("the request is answered");
        let numbers: Vec<u64> = tokens["data"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()).collect();
        let mut line = 0;
        numbers
            .chunks(5)
            .map(|token| {
                line += token[0];
                line
            })
            .collect()
    }
}

fn uri() -> String {
    format!("file://{}", PathBuf::from(MAIN).display())
}

#[test]
fn a_request_cancelled_before_its_turn_is_not_answered_and_changes_that_wait_are_built_together() {
    let server = Server::start();
    server.at_once(|server| {
        server.open("\\one\n");
        server.ask_for_tokens(1);
        server.change(2, "\n\\two\n");
        server.cancel(1);
        server.ask_for_tokens(2);
        server.change(3, "\n\n\\three\n");
        server.cancel(2);
        server.ask_for_tokens(3);
    });
    for id in [1, 2] {
        let error = server.answer(id).response_result.expect_err("the request was cancelled");
        assert_eq!(error.code, ErrorCode::RequestCanceled as i32);
    }
    assert_eq!(server.lines_with_tokens(3), [2]);
    assert_eq!(&*server.built.recv().unwrap(), "\n\n\\three\n");
    assert!(server.built.recv_timeout(2 * DEBOUNCE).is_err(), "only the last text is built");
}

#[test]
fn a_request_is_answered_from_the_text_it_was_sent_for() {
    let server = Server::start();
    server.at_once(|server| {
        server.open("\\one\n");
        server.ask_for_tokens(1);
        server.change(2, "\n\\one\n");
        server.ask_for_tokens(2);
        server.change(3, "\n\n\\one\n");
    });
    assert_eq!(server.lines_with_tokens(1), [0]);
    assert_eq!(server.lines_with_tokens(2), [1]);
}

#[test]
fn a_cancellation_that_comes_after_the_answer_concerns_no_later_request() {
    let server = Server::start();
    server.open("\\one\n");
    server.ask_for_tokens(1);
    assert_eq!(server.lines_with_tokens(1), [0]);
    server.cancel(1);
    server.ask_for_tokens(1);
    assert_eq!(server.lines_with_tokens(1), [0]);
}
