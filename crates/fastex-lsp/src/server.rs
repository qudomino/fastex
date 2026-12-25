use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, Sender};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    Cancel as CancelRequest, DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, LogMessage,
    Notification as _, PublishDiagnostics, ShowMessage,
};
use lsp_types::request::{Request as _, ShowDocument, Shutdown};
use lsp_types::{
    ClientCapabilities, CompletionItem, CompletionList, CompletionOptions, CompletionParams, CompletionResponse,
    Diagnostic, DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DocumentFormattingParams, DocumentHighlightParams, DocumentLinkOptions, DocumentLinkParams,
    DocumentRangeFormattingParams, DocumentSymbolParams, DocumentSymbolResponse, FoldingRangeParams,
    FoldingRangeProviderCapability, GotoDefinitionParams, HoverParams, HoverProviderCapability, InitializeParams,
    InitializeResult, InlayHintParams, LogMessageParams, MessageType, OneOf, Position, PublishDiagnosticsParams, Range,
    ReferenceParams, RenameOptions, RenameParams, SemanticTokenType, SemanticTokens, SemanticTokensFullOptions,
    SemanticTokensLegend, SemanticTokensOptions, SemanticTokensParams, SemanticTokensServerCapabilities,
    ServerCapabilities, ServerInfo, ShowDocumentParams, ShowMessageParams, SignatureHelpOptions, SignatureHelpParams,
    TextDocumentIdentifier, TextDocumentPositionParams, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncOptions, Url, WorkspaceSymbolParams,
};
use serde::Deserialize;
use serde_json::json;

use crate::analysis::{Analysis, Index, NameId, Origin};
use crate::documents::{Encoding, apply_change};
use crate::features::{self, BibFile, Client, DocCache, TOKEN_TYPES};
use crate::format::Format;
use crate::formatting;
use crate::pdf::{PDF_REQUEST, PdfMaker, PdfRuns};
use crate::pending::{Ended, PendingRequests};
use crate::requests::{self, Waiting};
use crate::root::{normalise, read_from_disk, root_of};
use crate::source::{Doc, Text, byte_column, unit_column};
use crate::trials::NotYet;
use crate::{BuildOutcome, Builder, Cancel, FromPreview, Host, Project, Settings, SourceLocation};

/// The request that answers with the preview's address, as `{"url": …}`.
pub const PREVIEW_REQUEST: &str = "fastex/preview";

/// The notification that names the position the preview is to show, or with `null`
/// parameters makes the preview forget it.
pub const REVEAL_NOTIFICATION: &str = "fastex/reveal";

/// The position the editor asked the preview to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revealed {
    pub source: SourceLocation,
    /// The [`Project::generation`] of the buffers `source` points into.
    pub generation: u64,
}

pub struct Options {
    /// How long the buffers must stay unchanged before a build starts.
    pub debounce: Duration,
    /// Settings that take precedence over the project's `fastex.toml`, which in turn takes
    /// precedence over those the editor sends.
    pub settings: Settings,
    pub preview_url: String,
    pub from_preview: Receiver<FromPreview>,
    /// Receives each position the editor asks the preview to show, and `None` when the
    /// preview is to forget the last one.
    pub reveal: Box<dyn Fn(Option<Revealed>) + Send>,
    pub pdf: Arc<dyn PdfMaker>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PdfParams {
    text_document: TextDocumentIdentifier,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializationOptions {
    debounce_ms: Option<u64>,
    main: Option<PathBuf>,
    format: Option<Format>,
    output_directory: Option<String>,
    language_features: Option<bool>,
}

pub fn serve_stdio(builder: impl Builder, options: Options) -> Result<()> {
    let (connection, io_threads) = Connection::stdio();
    serve(connection, builder, options)?;
    io_threads.join().context("the connection to the editor failed")?;
    Ok(())
}

/// Runs the server until the client shuts it down or disconnects.
pub fn serve(mut connection: Connection, mut builder: impl Builder, mut options: Options) -> Result<()> {
    let (id, params) = connection.initialize_start().context("the client did not initialize")?;
    let params: InitializeParams = serde_json::from_value(params).context("malformed initialize parameters")?;
    let mut editor = Settings::default();
    let mut language = true;
    if let Some(value) = params.initialization_options {
        let sent: InitializationOptions = serde_json::from_value(value).context(
            "initializationOptions must look like \
             {\"debounceMs\": 15, \"main\": \"path/to/main.tex\", \"format\": \"latex\", \"outputDirectory\": \"out\", \
             \"languageFeatures\": true}",
        )?;
        if let Some(ms) = sent.debounce_ms {
            options.debounce = Duration::from_millis(ms);
        }
        editor = Settings {
            main: sent.main,
            format: sent.format,
            output_directory: sent.output_directory,
            ..Settings::default()
        };
        language = sent.language_features.unwrap_or(true);
    }
    let encoding =
        Encoding::negotiate(params.capabilities.general.as_ref().and_then(|g| g.position_encodings.as_deref()));
    let mut missing_pictures = HashSet::new();
    let shows_documents =
        params.capabilities.window.as_ref().and_then(|w| w.show_document.as_ref()).is_some_and(|s| s.support);
    let sync = ServerCapabilities {
        position_encoding: Some(encoding.kind()),
        text_document_sync: Some(TextDocumentSyncCapability::Options(TextDocumentSyncOptions {
            open_close: Some(true),
            change: Some(TextDocumentSyncKind::INCREMENTAL),
            ..TextDocumentSyncOptions::default()
        })),
        ..ServerCapabilities::default()
    };
    if language {
        builder.record_for_language_features();
    }
    let result = InitializeResult {
        capabilities: if language { language_capabilities(sync) } else { sync },
        server_info: Some(ServerInfo {
            name: "fastex".to_string(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
    };
    connection
        .initialize_finish(id, serde_json::to_value(result)?)
        .context("the client did not complete initialization")?;
    let waiting = Waiting::default();
    connection.receiver = waiting.read_ahead(connection.receiver);
    log(&connection.sender, MessageType::INFO, format!("fastex: preview at {}", options.preview_url));

    let (indexes, built) = crossbeam_channel::unbounded();
    let scheduler = Scheduler::start(builder, options.debounce, connection.sender.clone(), indexes);
    let mut session = Session {
        documents: HashMap::new(),
        uris: HashMap::new(),
        explicit: options.settings.clone(),
        editor,
        active: PathBuf::new(),
        inferred_main: None,
        encoding,
        generation: 0,
        formatted: None,
        reformats: None,
    };
    let mut language = Language {
        enabled: language,
        client: client_of(&params.capabilities, encoding),
        refreshes: refreshes_of(&params.capabilities),
        docs: DocCache::default(),
        index: None,
        latest: None,
        formatting: Vec::new(),
        pending: PendingRequests::new(),
        bibs: Vec::new(),
        diagnosed: HashSet::new(),
    };
    let trial_ended = language.pending.ended.clone();
    let mut pdfs = PdfRuns::new(options.pdf.clone());
    let pdf_finished = pdfs.finished.clone();
    loop {
        crossbeam_channel::select! {
            recv(connection.receiver) -> message => {
                let Ok(message) = message else { break };
                match message {
                    Message::Request(request) => {
                        if request.method == Shutdown::METHOD {
                            language.give_up_trials(&connection.sender);
                            for response in pdfs.stop() {
                                connection.sender.send(response.into())?;
                            }
                        }
                        if connection.handle_shutdown(&request)? {
                            break;
                        }
                        if let Err(cancelled) = waiting.take(&request.id) {
                            connection.sender.send(cancelled.into())?;
                            continue;
                        }
                        if request.method == PDF_REQUEST {
                            match session.pdf_document(&request) {
                                Ok((main, settings)) => pdfs.request(request.id, main, settings),
                                Err(Failure(code, message)) => {
                                    let response = Response::new_err(request.id, code as i32, message);
                                    connection.sender.send(response.into())?;
                                }
                            }
                            continue;
                        }
                        while let Ok(finished) = built.try_recv() {
                            language.take(finished, &connection.sender, &mut session);
                        }
                        if language.enabled && FORMATTING_REQUESTS.contains(&request.method.as_str()) {
                            language.asked_to_format(request, &connection.sender, &mut session);
                            continue;
                        }
                        if request.method == PREVIEW_REQUEST {
                            let response = Response::new_ok(request.id, json!({ "url": options.preview_url }));
                            connection.sender.send(response.into())?;
                            continue;
                        }
                        language.answer(request, &connection.sender, &session);
                    }
                    Message::Notification(notification) if notification.method == REVEAL_NOTIFICATION => {
                        match session.revealed(notification.params) {
                            Ok(revealed) => (options.reveal)(revealed),
                            Err(error) => log(&connection.sender, MessageType::WARNING, format!("{error:#}")),
                        }
                    }
                    Message::Notification(notification) if notification.method == CancelRequest::METHOD => {
                        if let Some(request) = requests::cancelled_by(&notification).and_then(|id| language.cancel(&id)) {
                            connection.sender.send(requests::cancelled(request.id).into())?;
                        }
                    }
                    Message::Notification(notification) => match session.notify(notification) {
                        Ok(Some(path)) => {
                            language.docs.clear();
                            language.give_up_trials(&connection.sender);
                            language.give_up_formatting(
                                ErrorCode::ContentModified,
                                "the document changed before fastex could format it",
                                &connection.sender,
                            );
                            if path.extension().is_some_and(|e| e == "bib") {
                                language.refresh_bibs(&session);
                            }
                            if let Some(project) = session.project() {
                                scheduler.submit(project);
                            }
                        }
                        Ok(None) => {}
                        Err(error) => log(&connection.sender, MessageType::WARNING, format!("{error:#}")),
                    },
                    Message::Response(_) => {}
                }
            }
            recv(built) -> finished => {
                let Ok(finished) = finished else { continue };
                language.take(finished, &connection.sender, &mut session);
            }
            recv(trial_ended) -> ended => {
                let Ok(ended) = ended else { continue };
                language.answer_after(ended, &connection.sender, &session);
            }
            recv(pdf_finished) -> finished => {
                let Ok(finished) = finished else { continue };
                for response in pdfs.finish(finished) {
                    connection.sender.send(response.into())?;
                }
            }
            recv(options.from_preview) -> message => match message {
                Ok(FromPreview::Clicked(source)) if shows_documents => {
                    show_document(&connection.sender, &session, &source);
                }
                Ok(FromPreview::Clicked(_)) => {}
                Ok(FromPreview::MissingPicture(why)) => {
                    if missing_pictures.insert(why.clone()) {
                        warn(&connection.sender, format!("fastex: a picture is missing in the preview: {why}"));
                    }
                }
                Err(_) => options.from_preview = crossbeam_channel::never(),
            }
        }
    }
    drop(pdfs);
    scheduler.stop();
    Ok(())
}

fn client_of(capabilities: &ClientCapabilities, encoding: Encoding) -> Client {
    let completion = capabilities.text_document.as_ref().and_then(|t| t.completion.as_ref());
    let item = completion.and_then(|c| c.completion_item.as_ref());
    let signature = capabilities
        .text_document
        .as_ref()
        .and_then(|t| t.signature_help.as_ref())
        .and_then(|s| s.signature_information.as_ref());
    let parameter = signature.and_then(|s| s.parameter_information.as_ref());
    Client {
        encoding,
        snippets: item.and_then(|i| i.snippet_support).unwrap_or(false),
        images: capabilities.general.as_ref().is_some_and(|g| g.markdown.is_some()),
        label_offsets: parameter.and_then(|p| p.label_offset_support).unwrap_or(false),
    }
}

fn refreshes_of(capabilities: &ClientCapabilities) -> [bool; 2] {
    let workspace = capabilities.workspace.as_ref();
    [
        workspace.and_then(|w| w.semantic_tokens.as_ref()).and_then(|s| s.refresh_support).unwrap_or(false),
        workspace.and_then(|w| w.inlay_hint.as_ref()).and_then(|h| h.refresh_support).unwrap_or(false),
    ]
}

/// What the language features keep between requests.
struct Language {
    enabled: bool,
    client: Client,
    /// Whether the client takes requests to ask for semantic tokens and for inlay hints again.
    refreshes: [bool; 2],
    docs: DocCache,
    index: Option<Arc<Index>>,
    /// What the last build left, also one that stopped at an error.
    latest: Option<Finished>,
    /// The requests for formatting that wait for the build of the text as it is now.
    formatting: Vec<Request>,
    pending: PendingRequests,
    bibs: Vec<BibFile>,
    diagnosed: HashSet<PathBuf>,
}

const FORMATTING_REQUESTS: [&str; 2] = ["textDocument/formatting", "textDocument/rangeFormatting"];

/// What a build left for the language features.
#[derive(Clone)]
enum Finished {
    Indexed(Arc<Index>),
    /// The build of this generation has no record.
    Unrecorded(u64),
}

impl Language {
    fn take(&mut self, finished: Finished, sender: &Sender<Message>, session: &mut Session) {
        let replaced = (self.index.clone(), self.latest.replace(finished.clone()));
        if let Finished::Indexed(index) = finished {
            self.adopt(index, sender, session);
        }
        std::thread::spawn(move || drop(replaced));
        for pending in self.pending.take_all() {
            self.answer(pending.request, sender, session);
        }
        self.format(sender, session);
    }

    /// Takes a request for formatting, and answers it at once if it is about a `.bib` file.
    fn asked_to_format(&mut self, request: Request, sender: &Sender<Message>, session: &mut Session) {
        if formatting_target(&request).is_ok_and(|(path, _)| path.extension().is_some_and(|e| e == "bib")) {
            answer_formatting(request, None, session, sender);
        } else {
            self.formatting.push(request);
            self.format(sender, session);
        }
    }

    /// Answers `request`, or lets it wait if the answer depends on a trial.
    fn answer(&mut self, request: Request, sender: &Sender<Message>, session: &Session) {
        let (response, awaited) = respond(&request, session, self);
        if let (Some(trial), Some(index)) = (awaited, &self.index) {
            self.pending.add(request, response, index.clone(), trial);
        } else {
            let _ = sender.send(response.into());
        }
    }

    /// The request `id`, which waits for a build or a trial, and does not any more.
    fn cancel(&mut self, id: &RequestId) -> Option<Request> {
        if let Some(at) = self.formatting.iter().position(|r| r.id == *id) {
            return Some(self.formatting.remove(at));
        }
        self.pending.cancel(id).map(|p| p.request)
    }

    fn answer_after(&mut self, trial: Ended, sender: &Sender<Message>, session: &Session) {
        let Some(pending) = self.pending.take(&trial) else { return };
        if trial.known {
            self.answer(pending.request, sender, session);
        } else {
            let _ = sender.send(pending.without.into());
        }
    }

    /// Answers the requests that wait for trials without those, as their text is gone.
    fn give_up_trials(&mut self, sender: &Sender<Message>) {
        for pending in self.pending.take_all() {
            let _ = sender.send(pending.without.into());
        }
    }

    /// Answers the requests for formatting if the last build was one of the text as it is
    /// now, or if there is nothing to build.
    fn format(&mut self, sender: &Sender<Message>, session: &mut Session) {
        if self.formatting.is_empty() {
            return;
        }
        let index = match &self.latest {
            Some(Finished::Indexed(index)) if index.analysis.generation == session.generation => index.clone(),
            Some(Finished::Unrecorded(generation)) if *generation == session.generation => {
                let why = "fastex could not build the document, so it does not know how TeX reads it";
                return self.give_up_formatting(ErrorCode::RequestFailed, why, sender);
            }
            _ if session.project().is_none() => {
                let why = "fastex previews no document, so it does not know how TeX reads this one";
                return self.give_up_formatting(ErrorCode::RequestFailed, why, sender);
            }
            _ => return,
        };
        for request in std::mem::take(&mut self.formatting) {
            answer_formatting(request, Some(&index), session, sender);
        }
    }

    fn give_up_formatting(&mut self, code: ErrorCode, why: &str, sender: &Sender<Message>) {
        for request in self.formatting.drain(..) {
            let _ = sender.send(Response::new_err(request.id, code as i32, why.to_string()).into());
        }
    }

    fn context<'a>(&'a self, session: &'a Session) -> features::Context<'a> {
        features::Context {
            index: self.index.as_deref(),
            open: &session.documents,
            client: self.client,
            bibs: &self.bibs,
            docs: &self.docs,
            awaited: Cell::default(),
        }
    }

    /// Answers from `index` from now on, or takes only its diagnostics if it does not
    /// replace the one there is.
    fn adopt(&mut self, index: Arc<Index>, sender: &Sender<Message>, session: &Session) {
        self.refresh_bibs(session);
        if self.index.as_ref().is_some_and(|old| !replaces(&index.analysis, &old.analysis)) {
            let docs = DocCache::default();
            let context = features::Context { index: Some(&index), docs: &docs, ..self.context(session) };
            let found = diagnostics_of(&context, sender);
            self.publish_diagnostics(found, sender);
            return;
        }
        self.index = Some(index);
        self.docs.clear();
        let found = diagnostics_of(&self.context(session), sender);
        self.publish_diagnostics(found, sender);
        refresh(sender, self.refreshes);
    }

    /// Reads the `.bib` files of the document's directory, open buffers first.
    fn refresh_bibs(&mut self, session: &Session) {
        let Some(dir) =
            self.index.as_ref().map(|i| i.analysis.dir.clone()).or_else(|| session.project().map(|p| p.dir()))
        else {
            return;
        };
        let mut paths: Vec<PathBuf> =
            session.documents.keys().filter(|p| p.extension().is_some_and(|e| e == "bib")).cloned().collect();
        paths.extend(
            features::files_below(&dir)
                .iter()
                .filter(|p| p.extension().is_some_and(|e| e == "bib"))
                .map(|p| normalise(p)),
        );
        paths.sort();
        paths.dedup();
        self.bibs = paths
            .into_iter()
            .filter_map(|path| {
                let text: Arc<str> = match session.documents.get(&path) {
                    Some(t) => t.clone(),
                    None => String::from_utf8_lossy(&std::fs::read(&path).ok()?).as_ref().into(),
                };
                let entries = fastex_bib::entries(&text);
                Some(BibFile { path, text: Text::new(text), entries })
            })
            .collect();
    }

    fn publish_diagnostics(&mut self, found: Option<Found>, sender: &Sender<Message>) {
        let Some(found) = found else { return };
        let mut published = HashSet::new();
        for (path, diagnostics) in found
            .iter()
            .map(|(p, d)| (p.clone(), d.clone()))
            .chain(self.diagnosed.iter().filter(|p| !found.contains_key(*p)).map(|p| (p.clone(), Vec::new())))
        {
            let Ok(uri) = Url::from_file_path(&path) else { continue };
            let params = PublishDiagnosticsParams { uri, diagnostics, version: None };
            let _ = sender.send(Notification::new(PublishDiagnostics::METHOD.to_string(), params).into());
            published.insert(path);
        }
        self.diagnosed = found.into_keys().collect();
    }
}

/// Whether the server answers from `new` rather than go on with `old`: a run that stopped
/// at an error does not replace a complete one of the same document.
fn replaces(new: &Analysis, old: &Analysis) -> bool {
    new.complete || !old.complete || new.main != old.main
}

type Found = HashMap<PathBuf, Vec<Diagnostic>>;

/// The diagnostics of a build, or none and a line in the log if finding them panics.
fn diagnostics_of(context: &features::Context, sender: &Sender<Message>) -> Option<Found> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| context.diagnostics())) {
        Ok(found) => Some(found),
        Err(payload) => {
            let why = panic_text(payload.as_ref());
            log(sender, MessageType::ERROR, format!("fastex failed while finding diagnostics: {why}"));
            None
        }
    }
}

/// Asks the client to request the features that depend on the build again.
fn refresh(sender: &Sender<Message>, supported: [bool; 2]) {
    let methods = ["workspace/semanticTokens/refresh", "workspace/inlayHint/refresh"];
    for (i, method) in methods.iter().enumerate().filter(|&(i, _)| supported[i]) {
        let id =
            lsp_server::RequestId::from(format!("fastex-refresh-{i}-{}", REFRESHES.fetch_add(1, Ordering::Relaxed)));
        let _ = sender.send(Request::new(id, method.to_string(), serde_json::Value::Null).into());
    }
}

static REFRESHES: AtomicU64 = AtomicU64::new(0);

/// Has the editor show a warning.
fn warn(sender: &Sender<Message>, message: String) {
    let params = ShowMessageParams { typ: MessageType::WARNING, message };
    let _ = sender.send(Notification::new(ShowMessage::METHOD.to_string(), params).into());
}

/// Asks the client to show `source` and to put the cursor there.
fn show_document(sender: &Sender<Message>, session: &Session, source: &SourceLocation) {
    static SHOWN: AtomicU64 = AtomicU64::new(0);
    let Some(uri) = session.uris.get(&source.file).cloned().or_else(|| Url::from_file_path(&source.file).ok()) else {
        log(sender, MessageType::WARNING, format!("fastex: cannot name {} by a URI", source.file.display()));
        return;
    };
    let at = session.position_of(source);
    let params =
        ShowDocumentParams { uri, external: None, take_focus: Some(true), selection: Some(Range::new(at, at)) };
    let id = lsp_server::RequestId::from(format!("fastex-show-{}", SHOWN.fetch_add(1, Ordering::Relaxed)));
    let _ = sender.send(Request::new(id, ShowDocument::METHOD.to_string(), params).into());
}

fn language_capabilities(sync: ServerCapabilities) -> ServerCapabilities {
    ServerCapabilities {
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        references_provider: Some(OneOf::Left(true)),
        document_highlight_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec!["\\".to_string(), "{".to_string(), ",".to_string()]),
            ..CompletionOptions::default()
        }),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(["{", "}", "["].map(String::from).to_vec()),
            retrigger_characters: Some(vec!["]".to_string()]),
            ..SignatureHelpOptions::default()
        }),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
            SemanticTokensOptions {
                legend: SemanticTokensLegend {
                    token_types: TOKEN_TYPES.iter().map(|t| SemanticTokenType::new(t)).collect(),
                    token_modifiers: Vec::new(),
                },
                full: Some(SemanticTokensFullOptions::Bool(true)),
                ..SemanticTokensOptions::default()
            },
        )),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        document_link_provider: Some(DocumentLinkOptions {
            resolve_provider: Some(false),
            work_done_progress_options: Default::default(),
        }),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        inlay_hint_provider: Some(OneOf::Left(true)),
        document_formatting_provider: Some(OneOf::Left(true)),
        document_range_formatting_provider: Some(OneOf::Left(true)),
        ..sync
    }
}

/// The answer to `request` as far as it is known, and a trial that would tell more.
fn respond(request: &Request, session: &Session, language: &Language) -> (Response, Option<NotYet>) {
    if !language.enabled {
        let why = format!("fastex's language features are off; it does not handle {}", request.method);
        return (Response::new_err(request.id.clone(), ErrorCode::MethodNotFound as i32, why), None);
    }
    let context = language.context(session);
    let response = match answered(request, || answer(request, &context)) {
        Ok(value) => Response::new_ok(request.id.clone(), value),
        Err(Failure(code, message)) => Response::new_err(request.id.clone(), code as i32, message),
    };
    (response, context.awaited.take())
}

/// What `answer` gives for `request`, with a panic in it as a failure.
fn answered<T>(request: &Request, answer: impl FnOnce() -> Result<T, Failure>) -> Result<T, Failure> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(answer)).unwrap_or_else(|payload| {
        let why = panic_text(payload.as_ref());
        Err(Failure(ErrorCode::InternalError, format!("fastex failed while answering {}: {why}", request.method)))
    })
}

/// The file that a request for formatting is about, and the range if it is not all of it.
fn formatting_target(request: &Request) -> Result<(PathBuf, Option<Range>), Failure> {
    let (document, range) = if request.method == FORMATTING_REQUESTS[0] {
        (parse::<DocumentFormattingParams>(request)?.text_document, None)
    } else {
        let params: DocumentRangeFormattingParams = parse(request)?;
        (params.text_document, Some(params.range))
    };
    Ok((path_of(&document.uri)?, range))
}

/// Answers a request for formatting. `index` is that of a build of the text as it is now;
/// a `.bib` file needs none.
fn answer_formatting(request: Request, index: Option<&Index>, session: &mut Session, sender: &Sender<Message>) {
    let response = match answered(&request, || format_document(&request, index, session)) {
        Ok((edits, warning, formatted)) => {
            if let Some(warning) = warning {
                warn(sender, warning);
            }
            session.formatted = Some(formatted);
            Response::new_ok(request.id, edits)
        }
        Err(Failure(code, message)) => Response::new_err(request.id, code as i32, message),
    };
    let _ = sender.send(response.into());
}

/// The edits a request for formatting asks for, a warning to go with them, and what the
/// document then reads.
fn format_document(
    request: &Request,
    index: Option<&Index>,
    session: &Session,
) -> Result<(serde_json::Value, Option<String>, Formatted), Failure> {
    let (path, range) = formatting_target(request)?;
    let failed = |why: String| Failure(ErrorCode::RequestFailed, why);
    let text = session.documents.get(&path).ok_or_else(|| failed(format!("{} is not open", path.display())))?;
    let settings = session.settings_for(&path).map_err(failed)?;
    let style = formatting::Style {
        refill: settings.refill_paragraphs.unwrap_or(true),
        width: settings.line_width.map_or(formatting::Style::default().width, |width| width.get() as usize),
    };
    let file = index.and_then(|index| index.file_id(&path));
    let built = index.zip(file).and_then(|(index, file)| index.text(file));
    let doc = Doc::new(&path, text.clone(), built, file, session.encoding);
    let (edits, warning) = match index {
        Some(index) => formatting::edits(index, &doc, style, range),
        None => formatting::database_edits(&doc, style, range),
    }
    .map_err(failed)?;
    let text = formatting::applied(&doc, &edits);
    Ok((json!(edits), warning, Formatted { path, text, generation: session.generation }))
}

struct Failure(ErrorCode, String);

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without a message".to_string())
}

fn parse<P: serde::de::DeserializeOwned>(request: &Request) -> Result<P, Failure> {
    serde_json::from_value(request.params.clone()).map_err(|e| Failure(ErrorCode::InvalidParams, e.to_string()))
}

fn path_of(uri: &Url) -> Result<PathBuf, Failure> {
    file_path(uri).map_err(|e| Failure(ErrorCode::InvalidParams, e.to_string()))
}

fn answer(request: &Request, cx: &features::Context) -> Result<serde_json::Value, Failure> {
    let ok = |v: serde_json::Value| Ok(v);
    match request.method.as_str() {
        "textDocument/hover" => {
            let p: HoverParams = parse(request)?;
            let tp = p.text_document_position_params;
            ok(json!(cx.hover(&path_of(&tp.text_document.uri)?, tp.position)))
        }
        "textDocument/definition" => {
            let p: GotoDefinitionParams = parse(request)?;
            let tp = p.text_document_position_params;
            ok(json!(cx.definition(&path_of(&tp.text_document.uri)?, tp.position)))
        }
        "textDocument/references" => {
            let p: ReferenceParams = parse(request)?;
            let tp = p.text_document_position;
            ok(json!(cx.references(&path_of(&tp.text_document.uri)?, tp.position, p.context.include_declaration)))
        }
        "textDocument/documentHighlight" => {
            let p: DocumentHighlightParams = parse(request)?;
            let tp = p.text_document_position_params;
            ok(json!(cx.highlights(&path_of(&tp.text_document.uri)?, tp.position)))
        }
        "textDocument/completion" => {
            let p: CompletionParams = parse(request)?;
            let tp = p.text_document_position;
            let offered = cx.completion(&path_of(&tp.text_document.uri)?, tp.position);
            ok(json!(completion_response(offered)))
        }
        "textDocument/signatureHelp" => {
            let p: SignatureHelpParams = parse(request)?;
            let tp = p.text_document_position_params;
            ok(json!(cx.signature_help(&path_of(&tp.text_document.uri)?, tp.position)))
        }
        "textDocument/semanticTokens/full" => {
            let p: SemanticTokensParams = parse(request)?;
            let data = cx.semantic_tokens(&path_of(&p.text_document.uri)?);
            ok(json!(SemanticTokens { result_id: None, data }))
        }
        "textDocument/documentSymbol" => {
            let p: DocumentSymbolParams = parse(request)?;
            ok(json!(DocumentSymbolResponse::Nested(cx.document_symbols(&path_of(&p.text_document.uri)?))))
        }
        "workspace/symbol" => {
            let p: WorkspaceSymbolParams = parse(request)?;
            ok(json!(cx.workspace_symbols(&p.query)))
        }
        "textDocument/foldingRange" => {
            let p: FoldingRangeParams = parse(request)?;
            ok(json!(cx.folding_ranges(&path_of(&p.text_document.uri)?)))
        }
        "textDocument/documentLink" => {
            let p: DocumentLinkParams = parse(request)?;
            ok(json!(cx.document_links(&path_of(&p.text_document.uri)?)))
        }
        "textDocument/inlayHint" => {
            let p: InlayHintParams = parse(request)?;
            ok(json!(cx.inlay_hints(&path_of(&p.text_document.uri)?, p.range)))
        }
        "textDocument/prepareRename" => {
            let p: TextDocumentPositionParams = parse(request)?;
            match cx.prepare_rename(&path_of(&p.text_document.uri)?, p.position) {
                Ok(range) => ok(json!(range)),
                Err(why) => Err(Failure(ErrorCode::RequestFailed, why)),
            }
        }
        "textDocument/rename" => {
            let p: RenameParams = parse(request)?;
            let tp = p.text_document_position;
            match cx.rename(&path_of(&tp.text_document.uri)?, tp.position, &p.new_name) {
                Ok(edit) => ok(json!(edit)),
                Err(why) => Err(Failure(ErrorCode::RequestFailed, why)),
            }
        }
        other => Err(Failure(ErrorCode::MethodNotFound, format!("fastex does not handle {other}"))),
    }
}

fn log(sender: &Sender<Message>, typ: MessageType, message: String) {
    let params = LogMessageParams { typ, message };
    let _ = sender.send(Notification::new(LogMessage::METHOD.to_string(), params).into());
}

struct Session {
    documents: HashMap<PathBuf, Arc<str>>,
    /// The URI the editor opened each document with.
    uris: HashMap<PathBuf, Url>,
    explicit: Settings,
    editor: Settings,
    active: PathBuf,
    inferred_main: Option<PathBuf>,
    encoding: Encoding,
    generation: u64,
    /// What the editor was last told to do to format a document, until something else
    /// changes.
    formatted: Option<Formatted>,
    /// See [`Project::reformats`].
    reformats: Option<u64>,
}

/// The text that formatting a document gives.
struct Formatted {
    path: PathBuf,
    text: Arc<str>,
    /// The generation of the text it was made from.
    generation: u64,
}

fn file_path(uri: &Url) -> Result<PathBuf> {
    match uri.to_file_path() {
        Ok(path) => Ok(normalise(&path)),
        Err(()) => bail!("fastex previews files on disk only; ignoring {uri}"),
    }
}

impl Session {
    /// Applies a notification, reporting which document changed, if any.
    fn notify(&mut self, notification: Notification) -> Result<Option<PathBuf>> {
        match notification.method.as_str() {
            DidOpenTextDocument::METHOD => {
                let params: DidOpenTextDocumentParams = notification.extract(DidOpenTextDocument::METHOD)?;
                let path = file_path(&params.text_document.uri)?;
                self.uris.insert(path.clone(), params.text_document.uri);
                self.update(path.clone(), params.text_document.text.into());
                Ok(Some(path))
            }
            DidChangeTextDocument::METHOD => {
                let params: DidChangeTextDocumentParams = notification.extract(DidChangeTextDocument::METHOD)?;
                let path = file_path(&params.text_document.uri)?;
                let Some(current) = self.documents.get(&path) else {
                    bail!("received changes to {} before it was opened", path.display());
                };
                let mut text = current.to_string();
                for change in &params.content_changes {
                    apply_change(&mut text, change, self.encoding)
                        .with_context(|| format!("cannot apply a change to {}", path.display()))?;
                }
                self.update(path.clone(), text.into());
                Ok(Some(path))
            }
            DidCloseTextDocument::METHOD => {
                let params: DidCloseTextDocumentParams = notification.extract(DidCloseTextDocument::METHOD)?;
                let path = file_path(&params.text_document.uri)?;
                let removed = self.documents.remove(&path).is_some();
                self.uris.remove(&path);
                if removed {
                    self.generation += 1;
                    (self.formatted, self.reformats) = (None, None);
                }
                Ok(removed.then_some(path))
            }
            _ => Ok(None),
        }
    }

    fn text(&self, path: &Path) -> Option<Text> {
        self.documents.get(path).cloned().or_else(|| read_from_disk(path)).map(Text::new)
    }

    fn revealed(&self, params: serde_json::Value) -> Result<Option<Revealed>> {
        let params: Option<TextDocumentPositionParams> = serde_json::from_value(params)
            .with_context(|| format!("{REVEAL_NOTIFICATION} takes a text document position or null"))?;
        let Some(TextDocumentPositionParams { text_document, position }) = params else { return Ok(None) };
        let file = file_path(&text_document.uri)?;
        let line = position.line.saturating_add(1);
        let column = self.text(&file).map(|text| byte_column(text.line(line), position.character, self.encoding));
        Ok(Some(Revealed { source: SourceLocation { file, line, column }, generation: self.generation }))
    }

    /// Where `source` is for the client; without a column, its line's first non-blank character.
    fn position_of(&self, source: &SourceLocation) -> Position {
        let Some(text) = self.text(&source.file) else {
            return Position::new(source.line.saturating_sub(1), 0);
        };
        let number = source.line.clamp(1, text.lines());
        let line = text.line(number);
        let column =
            source.column.unwrap_or_else(|| line.find(|c: char| !c.is_whitespace()).unwrap_or_default() as u32);
        Position::new(number - 1, unit_column(line, column, self.encoding))
    }

    fn update(&mut self, path: PathBuf, text: Arc<str>) {
        self.documents.insert(path.clone(), text.clone());
        self.generation += 1;
        self.formatted = self.formatted.take().filter(|formatted| formatted.path == path);
        self.reformats = self.formatted.take_if(|formatted| formatted.text == text).map(|f| f.generation);
        if path.extension().is_some_and(|e| e == "bib") {
            return;
        }
        self.inferred_main = Some(self.root_for(&path, &text));
        self.active = path;
    }

    /// The root document the preview shows once `path`, whose contents are `text`, changes,
    /// when no setting names one.
    fn root_for(&self, path: &Path, text: &str) -> PathBuf {
        let read = |path: &Path| self.documents.get(path).cloned().or_else(|| read_from_disk(path));
        let current = self.inferred_main.as_deref();
        root_of(path, text, current, &read).unwrap_or_else(|| current.unwrap_or(path).to_path_buf())
    }

    /// The root document of which a [`PDF_REQUEST`] asks for the PDF, with its settings.
    fn pdf_document(&self, request: &Request) -> Result<(PathBuf, Settings), Failure> {
        let failed = |message: String| Failure(ErrorCode::RequestFailed, message);
        let project = match parse::<Option<PdfParams>>(request)? {
            None => self.project(),
            Some(params) => {
                let path = path_of(&params.text_document.uri)?;
                let root = if path.extension().is_some_and(|e| e == "bib") {
                    self.inferred_main.clone()
                } else {
                    let text = self.documents.get(&path).cloned().or_else(|| read_from_disk(&path));
                    let text = text.ok_or_else(|| failed(format!("cannot read {}", path.display())))?;
                    Some(self.root_for(&path, &text))
                };
                self.project_of(&path, root)
            }
        };
        let project = project.ok_or_else(|| failed("no TeX document is open".to_string()))?;
        Ok((project.main, project.settings.map_err(failed)?))
    }

    fn project(&self) -> Option<Project> {
        self.project_of(&self.active, self.inferred_main.clone())
    }

    /// The project of `file`, whose root document is `inferred` when no setting names it.
    fn project_of(&self, file: &Path, inferred: Option<PathBuf>) -> Option<Project> {
        let active = self.settings_for(file);
        let chosen = active.as_ref().map_or(&self.explicit.main, |s| &s.main);
        let main = chosen.as_deref().map(normalise).or(inferred)?;
        let settings = active.and_then(|_| self.settings_for(&main));
        let buffers: BTreeMap<PathBuf, Arc<str>> =
            self.documents.iter().map(|(path, text)| (path.clone(), text.clone())).collect();
        Some(Project { main, buffers, settings, generation: self.generation, reformats: self.reformats })
    }

    fn settings_for(&self, file: &Path) -> Result<Settings, String> {
        let project = Settings::of_project(file).map_err(|error| format!("{error:#}"))?;
        Ok(self.explicit.clone().or(project).or(self.editor.clone()))
    }
}

#[derive(Default)]
struct Pending {
    project: Option<Arc<Project>>,
    last_change: Option<Instant>,
    /// The builder may want to build the same project again.
    woken: bool,
    stopping: bool,
}

struct Shared {
    pending: Mutex<Pending>,
    wake: Condvar,
    debounce: Duration,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self) {
        self.lock().woken = true;
        self.wake.notify_all();
    }

    fn settled(&self, pending: &Pending) -> bool {
        pending.last_change.is_none_or(|at| at.elapsed() >= self.debounce)
    }
}

/// Runs builds on a thread of their own: each waits until the buffers have been
/// quiet for the debounce interval, and is told once a newer project has.
struct Scheduler {
    shared: Arc<Shared>,
    thread: std::thread::JoinHandle<()>,
}

impl Scheduler {
    fn start(
        builder: impl Builder,
        debounce: Duration,
        sender: Sender<Message>,
        indexes: Sender<Finished>,
    ) -> Scheduler {
        let shared = Arc::new(Shared { pending: Mutex::new(Pending::default()), wake: Condvar::new(), debounce });
        let thread = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("fastex-build".to_string())
                .spawn(move || build_loop(builder, &shared, &sender, &indexes))
                .expect("cannot start the build thread")
        };
        Scheduler { shared, thread }
    }

    fn submit(&self, project: Project) {
        let mut pending = self.shared.lock();
        pending.project = Some(Arc::new(project));
        pending.last_change = Some(Instant::now());
        self.shared.wake.notify_all();
    }

    fn stop(self) {
        self.shared.lock().stopping = true;
        self.shared.wake.notify_all();
        let _ = self.thread.join();
    }
}

/// Without the trial that the items depend on, the editor gets a list to ask for again.
fn completion_response(offered: Result<Vec<CompletionItem>, NotYet>) -> CompletionResponse {
    match offered {
        Ok(items) => CompletionResponse::Array(items),
        Err(NotYet { .. }) => CompletionResponse::List(CompletionList { is_incomplete: true, items: Vec::new() }),
    }
}

/// How long the first answers from a build may wait for trials of its commands.
const TRIALS_BEFORE_ANSWERS: Duration = Duration::from_millis(20);

/// Trials of the commands a document gives arguments.
struct Trying<'a> {
    index: &'a Index,
    commands: Vec<(NameId, Origin)>,
    tried: usize,
    took: Duration,
}

impl Trying<'_> {
    fn of(index: &Index) -> Trying<'_> {
        Trying { index, commands: index.commands_with_arguments(), tried: 0, took: Duration::ZERO }
    }

    /// Tries the commands left until `stop` returns true.
    fn go_on(&mut self, stop: &dyn Fn() -> bool) {
        let started = Instant::now();
        while let Some(&(name, origin)) = self.commands.get(self.tried)
            && !stop()
        {
            let _ = self.index.learnt(name, origin, stop);
            if stop() {
                break;
            }
            self.tried += 1;
        }
        self.took += started.elapsed();
    }

    fn summary(&self) -> String {
        let (tried, all, ms) = (self.tried, self.commands.len(), self.took.as_secs_f64() * 1000.0);
        format!("fastex: tried {tried} of {all} commands out in {ms:.1} ms")
    }
}

/// What a build recorded, and how long it took to export.
type Record = (Analysis, Duration);

fn build_loop(mut builder: impl Builder, shared: &Arc<Shared>, sender: &Sender<Message>, indexes: &Sender<Finished>) {
    let (analyses, to_index) = crossbeam_channel::unbounded::<Record>();
    let indexer = {
        let (shared, sender, indexes) = (shared.clone(), sender.clone(), indexes.clone());
        std::thread::Builder::new()
            .name("fastex-index".to_string())
            .spawn(move || {
                let mut waiting = Vec::new();
                loop {
                    if waiting.is_empty() {
                        let Ok(record) = to_index.recv() else { break };
                        waiting.push(record);
                    }
                    waiting.extend(to_index.try_iter());
                    drop_outdated(&mut waiting);
                    let (analysis, exported) = waiting.remove(0);
                    let indexing = Instant::now();
                    let events = analysis.end();
                    let index = Arc::new(Index::new(analysis));
                    let indexed = indexing.elapsed();
                    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
                    let summary = format!(
                        "fastex: language index of {events} entries, exported in {:.1} ms, indexed in {:.1} ms",
                        ms(exported),
                        ms(indexed)
                    );
                    let superseded = || !waiting.is_empty() || !to_index.is_empty() || shared.lock().stopping;
                    let mut trials = Trying::of(&index);
                    trials.go_on(&|| superseded() || indexing.elapsed() > indexed + TRIALS_BEFORE_ANSWERS);
                    log(&sender, MessageType::LOG, summary);
                    let _ = indexes.send(Finished::Indexed(index.clone()));
                    trials.go_on(&superseded);
                    index.settle_outline();
                    log(&sender, MessageType::LOG, trials.summary());
                }
            })
            .expect("cannot start the indexing thread")
    };
    let host = {
        let (shared, sender) = (shared.clone(), sender.clone());
        let log = move |warning, message| {
            log(&sender, if warning { MessageType::WARNING } else { MessageType::LOG }, message);
        };
        Host { wake: Arc::new(move || shared.wake()), log: Arc::new(log) }
    };
    builder.connect(host);
    build_loop_with(&mut builder, shared, sender, &analyses, indexes);
    drop(analyses);
    let _ = indexer.join();
}

/// Leaves the last record and, if its run stopped at an error, the last one before it of a
/// complete run, from which the server is to go on answering.
fn drop_outdated(records: &mut Vec<Record>) {
    let Some(last) = records.pop() else { return };
    let complete = records.drain(..).rfind(|(analysis, _)| analysis.complete && !last.0.complete);
    records.extend(complete.into_iter().chain([last]));
}

/// Sends the record of the last build on to be indexed; returns whether there was one.
fn export(builder: &mut impl Builder, superseded: &dyn Fn() -> bool, analyses: &Sender<Record>) -> bool {
    let exporting = Instant::now();
    let analysis = builder.analysis(superseded);
    let exported = analysis.is_some();
    if let Some(analysis) = analysis {
        let _ = analyses.send((analysis, exporting.elapsed()));
    }
    exported
}

fn build_loop_with(
    builder: &mut impl Builder,
    shared: &Shared,
    sender: &Sender<Message>,
    analyses: &Sender<Record>,
    indexes: &Sender<Finished>,
) {
    let mut built = 0;
    let mut told = 0;
    loop {
        let (project, again) = {
            let mut pending = shared.lock();
            loop {
                if pending.stopping {
                    return;
                }
                match &pending.project {
                    Some(project) if project.generation > built => {
                        let quiet_for = pending.last_change.map_or(Duration::MAX, |t| t.elapsed());
                        if quiet_for >= shared.debounce {
                            break (project.clone(), false);
                        }
                        pending = shared
                            .wake
                            .wait_timeout(pending, shared.debounce - quiet_for)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                    Some(project) if pending.woken => {
                        let project = project.clone();
                        pending.woken = false;
                        break (project, true);
                    }
                    _ => {
                        pending = shared.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
                    }
                }
            }
        };
        let superseded = || {
            let pending = shared.lock();
            pending.stopping
                || pending.woken
                || pending.project.as_ref().is_some_and(|p| p.generation > project.generation)
        };
        let mut export = |builder: &mut _| {
            if export(builder, &superseded, analyses) {
                told = project.generation;
            } else if told != project.generation && !superseded() {
                told = project.generation;
                let _ = indexes.send(Finished::Unrecorded(told));
            }
        };
        if again && !builder.wants_another_build() {
            export(builder);
            continue;
        }
        let cancelled = || {
            let pending = shared.lock();
            let newer_project = pending.project.as_ref().is_some_and(|p| p.generation > project.generation);
            if pending.stopping {
                Cancel::AtOnce
            } else if again && pending.woken || newer_project && shared.settled(&pending) {
                Cancel::ForNewer
            } else {
                Cancel::No
            }
        };
        let started = Instant::now();
        let outcome = builder.build(&project, &cancelled);
        built = project.generation;
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        match outcome {
            BuildOutcome::Built(summary) => {
                log(
                    sender,
                    MessageType::LOG,
                    format!("fastex: built {} in {elapsed:.0} ms: {summary}", project.main.display()),
                );
                if builder.wants_another_build() {
                    shared.wake();
                    continue;
                }
                if let Some(warning) = builder.settled(&project) {
                    warn(sender, warning);
                }
                export(builder);
            }
            BuildOutcome::Cancelled => {
                log(sender, MessageType::LOG, format!("fastex: superseded a build after {elapsed:.0} ms"))
            }
            BuildOutcome::Failed(error) => {
                log(sender, MessageType::ERROR, format!("fastex: cannot build {}: {error}", project.main.display()));
                let _ = indexes.send(Finished::Unrecorded(project.generation));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records each build once, and reports when it is asked for the record.
    struct Recording {
        record: Option<crate::analysis::Analysis>,
        asked: Sender<()>,
    }

    impl Builder for Recording {
        fn build(&mut self, project: &Project, _: &dyn Fn() -> Cancel) -> BuildOutcome {
            self.record = Some(crate::analysis::Analysis { generation: project.generation, ..Default::default() });
            BuildOutcome::Built(String::new())
        }

        fn analysis(&mut self, _: &dyn Fn() -> bool) -> Option<crate::analysis::Analysis> {
            let _ = self.asked.send(());
            self.record.take()
        }
    }

    #[test]
    fn a_record_counts_until_the_next_build() {
        let (sender, _messages) = crossbeam_channel::unbounded();
        let (asked, was_asked) = crossbeam_channel::unbounded();
        let (indexes, finished) = crossbeam_channel::unbounded();
        let scheduler = Scheduler::start(Recording { record: None, asked }, Duration::ZERO, sender, indexes);
        scheduler.submit(Project {
            main: PathBuf::from("/main.tex"),
            buffers: BTreeMap::new(),
            settings: Ok(Settings::default()),
            generation: 1,
            reformats: None,
        });
        was_asked.recv().unwrap();
        assert!(matches!(finished.recv(), Ok(Finished::Indexed(_))));
        for _ in 0..2 {
            scheduler.shared.wake();
            was_asked.recv().unwrap();
        }
        assert!(finished.try_recv().is_err(), "the build has its record although nothing new was made");
        scheduler.stop();
    }

    /// The run from which the server answers once it has taken `records` in turn, as whether
    /// it is complete and its generation, and its document.
    fn answers_from<'a>(records: impl IntoIterator<Item = &'a Record>) -> ((bool, u64), PathBuf) {
        let analyses = records.into_iter().map(|(analysis, _)| analysis);
        let run = analyses.reduce(|old, new| if replaces(new, old) { new } else { old }).unwrap();
        ((run.complete, run.generation), run.main.clone())
    }

    #[test]
    fn leaving_records_out_makes_no_answer_worse() {
        let kinds = [(true, "one"), (false, "one"), (true, "two"), (false, "two")];
        let record = |kind: usize, generation| {
            let (complete, main) = kinds[kind];
            (Analysis { complete, main: main.into(), generation, ..Analysis::default() }, Duration::ZERO)
        };
        for number in 0..kinds.len().pow(5) {
            let records = || (0..5).map(|i| record(number / kinds.len().pow(i) % kinds.len(), u64::from(i)));
            let all: Vec<Record> = records().collect();
            let mut waiting: Vec<Record> = records().skip(1).collect();
            drop_outdated(&mut waiting);
            assert!(waiting.len() <= 2);
            assert_eq!(waiting.last().unwrap().0.generation, 4, "its diagnostics and formatting need the last one");

            let (best, document) = answers_from(&all);
            let (found, of) = answers_from(all[..1].iter().chain(&waiting));
            assert_eq!(of, document);
            assert!(found >= best, "answers from {found:?} instead of {best:?}");
        }
    }

    #[test]
    fn a_client_gets_only_what_it_says_it_supports() {
        let capabilities = |json| serde_json::from_value::<ClientCapabilities>(json).unwrap();
        let bare = capabilities(serde_json::json!({}));
        let client = client_of(&bare, Encoding::Utf16);
        assert!(!client.snippets && !client.images);
        assert_eq!(refreshes_of(&bare), [false, false]);

        let full = capabilities(serde_json::json!({
            "general": {"markdown": {"parser": "marked"}},
            "textDocument": {"completion": {"completionItem": {"snippetSupport": true}}},
            "workspace": {"semanticTokens": {"refreshSupport": true}, "inlayHint": {"refreshSupport": true}},
        }));
        let client = client_of(&full, Encoding::Utf16);
        assert!(client.snippets && client.images);
        assert_eq!(refreshes_of(&full), [true, true]);
    }

    #[test]
    fn a_completion_without_its_trial_is_to_be_asked_for_again() {
        let not_yet = NotYet { command: 0, origin: Origin::Initial };
        assert_eq!(json!(completion_response(Err(not_yet))), json!({"isIncomplete": true, "items": []}));
        assert_eq!(json!(completion_response(Ok(Vec::new()))), json!([]));
    }
}
