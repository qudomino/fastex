use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use fastex_lsp::analysis::{Analysis, Event, MeaningInfo, MeaningKind, Pos};
use fastex_lsp::trials::{Learnt, Reply, Trials};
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

/// Makes an analysis of each build in which the command `\cmd` can be tried.
struct Analyses(Vec<Analysis>);

impl Builder for Analyses {
    fn build(&mut self, _: &Project, _: &dyn Fn() -> Cancel) -> BuildOutcome {
        BuildOutcome::Built("nothing".to_string())
    }

    fn analysis(&mut self, _: &dyn Fn() -> bool) -> Option<Analysis> {
        self.0.pop()
    }
}

/// Trials that end when the test sends their result.
struct Trying {
    begun: Sender<()>,
    results: Receiver<Reply>,
}

impl Trials for Trying {
    fn try_out(&self, _: &str, _: &Arc<MeaningInfo>, give_up: &dyn Fn() -> bool) -> Reply {
        self.begun.send(()).unwrap();
        while !give_up() {
            if let Ok(reply) = self.results.recv_timeout(Duration::from_millis(1)) {
                return reply;
            }
        }
        Reply::NotNow
    }
}

const ARGUMENT: &str = "\\def\\r@one{}\n\\cmd{";

/// The analysis of a run of [`ARGUMENT`], in which the name `r@one` is defined.
fn analysis(trials: Trying) -> Analysis {
    let info = |text: &str| {
        Arc::new(MeaningInfo {
            text: text.into(),
            kind: MeaningKind::Macro,
            math_only: false,
            atom: None,
            params: None,
            register: None,
            refs: Vec::new(),
            only_refs: false,
            csname_patterns: Vec::new(),
        })
    };
    let site = Pos { file: 1, line: 1, column: 4 };
    let main = PathBuf::from(MAIN);
    Analysis {
        complete: true,
        main: main.clone(),
        dir: "/nowhere".into(),
        files: vec![main.clone()],
        sources: [(main, ARGUMENT.into())].into(),
        record: [
            Event::Line { file: 1, line: 1, paragraph: false },
            Event::Define { name: 1, site, level: 1, meaning: 1, implicit: false },
            Event::Line { file: 1, line: 2, paragraph: false },
        ]
        .into_iter()
        .collect(),
        names: ["cmd", "r@one"].map(Arc::from).to_vec(),
        names_of: vec![0, 1],
        meanings: vec![Some(info("macro:#1->")), Some(info("macro:->"))],
        initial: vec![(0, 0)],
        trials: Some(Arc::new(trials)),
        ..Analysis::default()
    }
}

/// What a trial shows of a command that builds the name `r@` and its argument.
fn refers() -> Arc<Learnt> {
    Arc::new(Learnt { patterns: vec![("r@".into(), "".into())], conclusive: true, ..Learnt::default() })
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
        let (texts, built) = crossbeam_channel::unbounded();
        Server::with(Texts(texts), built)
    }

    /// A server that has indexed a build of [`ARGUMENT`].
    fn with_index(analysis: Analysis) -> Server {
        let server = Server::with(Analyses(vec![analysis]), crossbeam_channel::never());
        server.open(ARGUMENT);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match server.client.receiver.recv_deadline(deadline).expect("the build is indexed") {
                Message::Notification(n) if n.method == "textDocument/publishDiagnostics" => return server,
                Message::Notification(n) if n.params["message"].as_str().is_some_and(|m| m.contains("tried")) => {
                    return server;
                }
                _ => {}
            }
        }
    }

    fn with(builder: impl Builder, built: Receiver<Arc<str>>) -> Server {
        let (client, connection) = Connection::memory();
        let (release, released) = crossbeam_channel::unbounded();
        let (holding, held) = crossbeam_channel::unbounded();
        let options = Options {
            debounce: DEBOUNCE,
            settings: Settings::default(),
            preview_url: String::new(),
            from_preview: crossbeam_channel::never(),
            reveal: Box::new(move |_| {
                holding.send(()).unwrap();
                released.recv().unwrap();
            }),
            pdf: Arc::new(NoPdf),
        };
        std::thread::spawn(move || serve(connection, builder, options).unwrap());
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

    fn ask_for_completion(&self, id: i32) {
        let position = json!({"line": 1, "character": 5});
        self.request(id, "textDocument/completion", json!({"textDocument": {"uri": uri()}, "position": position}));
    }

    fn labels(&self, id: i32) -> Vec<String> {
        let items = self.answer(id).response_result.expect("the request is answered");
        items.as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap().to_string()).collect()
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

#[test]
fn a_database_is_formatted_as_it_was_when_it_was_asked_for() {
    let server = Server::start();
    let bib = "file:///nowhere/main.bib";
    let options = json!({"tabSize": 2, "insertSpaces": true});
    server.open("\\one\n");
    let document = json!({"uri": bib, "languageId": "bibtex", "version": 1, "text": "@misc{k,\n  a = 1\n}\n"});
    server.notify("textDocument/didOpen", json!({"textDocument": document}));
    server.at_once(|server| {
        let format = json!({"textDocument": {"uri": bib}, "options": options});
        server.request(1, "textDocument/formatting", format.clone());
        let changes = json!([{"text": "@misc{k,\n a = 1\n}\n"}]);
        let document = json!({"uri": bib, "version": 2});
        server.notify("textDocument/didChange", json!({"textDocument": document, "contentChanges": changes}));
        server.request(2, "textDocument/formatting", format);
    });
    assert_eq!(server.answer(1).response_result.unwrap(), json!([]));
    let edits = server.answer(2).response_result.unwrap();
    assert_eq!(edits.as_array().unwrap().len(), 1, "{edits}");
}

#[test]
fn a_request_for_formatting_that_waits_for_a_build_can_be_cancelled() {
    let server = Server::start();
    server.open("\\one\n");
    let options = json!({"tabSize": 2, "insertSpaces": true});
    server.request(1, "textDocument/formatting", json!({"textDocument": {"uri": uri()}, "options": options}));
    server.ask_for_tokens(2);
    assert_eq!(server.lines_with_tokens(2), [0]);
    server.cancel(1);
    let error = server.answer(1).response_result.expect_err("the request was cancelled");
    assert_eq!(error.code, ErrorCode::RequestCanceled as i32);
}

#[test]
fn a_completion_waits_for_its_trial_and_holds_nothing_else_up() {
    let (begun, begins) = crossbeam_channel::unbounded();
    let (end, results) = crossbeam_channel::unbounded();
    let server = Server::with_index(analysis(Trying { begun, results }));
    server.ask_for_completion(1);
    begins.recv().unwrap();
    server.ask_for_tokens(2);
    assert_eq!(server.lines_with_tokens(2), [0, 0, 1], "answered while the completion waits");
    end.send(Reply::Learnt(refers())).unwrap();
    assert_eq!(server.labels(1), ["one"]);
    server.ask_for_completion(3);
    assert_eq!(server.labels(3), ["one"], "without another trial");
    assert!(begins.is_empty());
}

#[test]
fn a_completion_that_waits_ends_with_its_text_or_when_it_is_cancelled() {
    let (begun, begins) = crossbeam_channel::unbounded();
    let (_end, results) = crossbeam_channel::unbounded();
    let server = Server::with_index(analysis(Trying { begun, results }));
    server.ask_for_completion(1);
    begins.recv().unwrap();
    server.cancel(1);
    let error = server.answer(1).response_result.expect_err("the request was cancelled");
    assert_eq!(error.code, ErrorCode::RequestCanceled as i32);
    server.ask_for_completion(2);
    begins.recv().unwrap();
    server.change(2, &ARGUMENT.replace("cmd{", "cmd{o"));
    let list = server.answer(2).response_result.unwrap();
    assert_eq!(list, json!({"isIncomplete": true, "items": []}), "the editor is to ask again");
}

#[test]
fn a_result_that_came_with_the_build_needs_no_trial() {
    let (begun, begins) = crossbeam_channel::unbounded();
    let (_end, results) = crossbeam_channel::unbounded();
    let mut analysis = analysis(Trying { begun, results });
    analysis.tried.insert(0, vec![(analysis.meanings[0].clone().unwrap(), refers())]);
    let server = Server::with_index(analysis);
    server.ask_for_completion(1);
    assert_eq!(server.labels(1), ["one"]);
    assert!(begins.is_empty());
}

#[test]
fn a_hover_waits_for_a_trial_only_if_the_argument_is_part_of_a_defined_name() {
    let (begun, begins) = crossbeam_channel::unbounded();
    let (end, results) = crossbeam_channel::unbounded();
    let server = Server::with_index(analysis(Trying { begun, results }));
    let hover = |id| {
        let position = json!({"line": 1, "character": 6});
        server.request(id, "textDocument/hover", json!({"textDocument": {"uri": uri()}, "position": position}));
    };
    server.change(2, &format!("{ARGUMENT}two}}"));
    hover(1);
    assert_eq!(server.answer(1).response_result.unwrap(), json!(null));
    assert!(begins.is_empty());
    server.change(3, &format!("{ARGUMENT}one}}"));
    hover(2);
    begins.recv().unwrap();
    end.send(Reply::Learnt(refers())).unwrap();
    let hover = server.answer(2).response_result.unwrap();
    assert_eq!(hover["contents"]["value"], "```tex\n\\r@one=macro:->\n```");
}
