use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use crossbeam_channel::Sender;
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, LogMessage, Notification as _,
};
use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, InitializeParams,
    InitializeResult, LogMessageParams, MessageType, ServerCapabilities, ServerInfo, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, Url,
};
use serde::Deserialize;
use serde_json::json;

use crate::documents::{Encoding, apply_change};
use crate::format::Format;
use crate::root::{normalise, read_from_disk, root_of};
use crate::{BuildOutcome, Builder, Project, Settings};

/// The request that answers with the preview's address, as `{"url": …}`.
pub const PREVIEW_REQUEST: &str = "fastex/preview";

#[derive(Clone, Debug)]
pub struct Options {
    /// How long the buffers must stay unchanged before a build starts.
    pub debounce: Duration,
    /// Settings that take precedence over the project's `fastex.toml`, which in turn takes
    /// precedence over those the editor sends.
    pub settings: Settings,
    pub preview_url: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializationOptions {
    debounce_ms: Option<u64>,
    main: Option<PathBuf>,
    format: Option<Format>,
    output_directory: Option<String>,
}

pub fn serve_stdio(builder: impl Builder, options: Options) -> Result<()> {
    let (connection, io_threads) = Connection::stdio();
    serve(connection, builder, options)?;
    io_threads.join().context("the connection to the editor failed")?;
    Ok(())
}

/// Runs the server until the client shuts it down or disconnects.
pub fn serve(connection: Connection, builder: impl Builder, mut options: Options) -> Result<()> {
    let (id, params) = connection.initialize_start().context("the client did not initialize")?;
    let params: InitializeParams = serde_json::from_value(params).context("malformed initialize parameters")?;
    let mut editor = Settings::default();
    if let Some(value) = params.initialization_options {
        let sent: InitializationOptions = serde_json::from_value(value).context(
            "initializationOptions must look like \
             {\"debounceMs\": 80, \"main\": \"path/to/main.tex\", \"format\": \"latex\", \"outputDirectory\": \"out\"}",
        )?;
        if let Some(ms) = sent.debounce_ms {
            options.debounce = Duration::from_millis(ms);
        }
        editor = Settings { main: sent.main, format: sent.format, output_directory: sent.output_directory };
    }
    let encoding =
        Encoding::negotiate(params.capabilities.general.as_ref().and_then(|g| g.position_encodings.as_deref()));
    let result = InitializeResult {
        capabilities: ServerCapabilities {
            position_encoding: Some(encoding.kind()),
            text_document_sync: Some(TextDocumentSyncCapability::Options(TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::INCREMENTAL),
                ..TextDocumentSyncOptions::default()
            })),
            ..ServerCapabilities::default()
        },
        server_info: Some(ServerInfo {
            name: "fastex".to_string(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
    };
    connection
        .initialize_finish(id, serde_json::to_value(result)?)
        .context("the client did not complete initialization")?;
    log(&connection.sender, MessageType::INFO, format!("fastex: preview at {}", options.preview_url));

    let scheduler = Scheduler::start(builder, options.debounce, connection.sender.clone());
    let mut session = Session {
        documents: HashMap::new(),
        explicit: options.settings.clone(),
        editor,
        active: PathBuf::new(),
        inferred_main: None,
        encoding,
        generation: 0,
    };
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    break;
                }
                let response = respond(&request, &options);
                connection.sender.send(response.into())?;
            }
            Message::Notification(notification) => match session.notify(notification) {
                Ok(true) => {
                    if let Some(project) = session.project() {
                        scheduler.submit(project);
                    }
                }
                Ok(false) => {}
                Err(error) => log(&connection.sender, MessageType::WARNING, format!("{error:#}")),
            },
            Message::Response(_) => {}
        }
    }
    scheduler.stop();
    Ok(())
}

fn respond(request: &Request, options: &Options) -> Response {
    if request.method == PREVIEW_REQUEST {
        Response::new_ok(request.id.clone(), json!({ "url": options.preview_url }))
    } else {
        Response::new_err(
            request.id.clone(),
            ErrorCode::MethodNotFound as i32,
            format!("fastex only synchronises documents for its preview; it does not handle {}", request.method),
        )
    }
}

fn log(sender: &Sender<Message>, typ: MessageType, message: String) {
    let params = LogMessageParams { typ, message };
    let _ = sender.send(Notification::new(LogMessage::METHOD.to_string(), params).into());
}

struct Session {
    documents: HashMap<PathBuf, Arc<str>>,
    explicit: Settings,
    editor: Settings,
    active: PathBuf,
    inferred_main: Option<PathBuf>,
    encoding: Encoding,
    generation: u64,
}

fn file_path(uri: &Url) -> Result<PathBuf> {
    match uri.to_file_path() {
        Ok(path) => Ok(normalise(&path)),
        Err(()) => bail!("fastex previews files on disk only; ignoring {uri}"),
    }
}

impl Session {
    /// Applies a notification, reporting whether the sources changed.
    fn notify(&mut self, notification: Notification) -> Result<bool> {
        match notification.method.as_str() {
            DidOpenTextDocument::METHOD => {
                let params: DidOpenTextDocumentParams = notification.extract(DidOpenTextDocument::METHOD)?;
                let path = file_path(&params.text_document.uri)?;
                self.update(path, params.text_document.text.into());
                Ok(true)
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
                self.update(path, text.into());
                Ok(true)
            }
            DidCloseTextDocument::METHOD => {
                let params: DidCloseTextDocumentParams = notification.extract(DidCloseTextDocument::METHOD)?;
                let path = file_path(&params.text_document.uri)?;
                let removed = self.documents.remove(&path).is_some();
                if removed {
                    self.generation += 1;
                }
                Ok(removed)
            }
            _ => Ok(false),
        }
    }

    fn update(&mut self, path: PathBuf, text: Arc<str>) {
        self.documents.insert(path.clone(), text.clone());
        let read = |path: &Path| self.documents.get(path).cloned().or_else(|| read_from_disk(path));
        if let Some(root) = root_of(&path, &text, self.inferred_main.as_deref(), &read) {
            self.inferred_main = Some(root);
        } else if self.inferred_main.is_none() {
            self.inferred_main = Some(path.clone());
        }
        self.active = path;
        self.generation += 1;
    }

    fn project(&self) -> Option<Project> {
        let settings_for = |file: &Path| {
            let project = Settings::of_project(file).map_err(|error| format!("{error:#}"))?;
            Ok::<Settings, String>(self.explicit.clone().or(project).or(self.editor.clone()))
        };
        let active = settings_for(&self.active);
        let chosen = active.as_ref().map_or(&self.explicit.main, |s| &s.main);
        let main = chosen.as_deref().map(normalise).or_else(|| self.inferred_main.clone())?;
        let settings = active.and_then(|_| settings_for(&main));
        let buffers: BTreeMap<PathBuf, Arc<str>> =
            self.documents.iter().map(|(path, text)| (path.clone(), text.clone())).collect();
        Some(Project { main, buffers, settings, generation: self.generation })
    }
}

#[derive(Default)]
struct Pending {
    project: Option<Arc<Project>>,
    last_change: Option<Instant>,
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

    fn settled(&self, pending: &Pending) -> bool {
        pending.last_change.is_none_or(|at| at.elapsed() >= self.debounce)
    }
}

/// Runs builds on a thread of their own: each waits until the buffers have been
/// quiet for the debounce interval, and is cancelled once a newer project has.
struct Scheduler {
    shared: Arc<Shared>,
    thread: std::thread::JoinHandle<()>,
}

impl Scheduler {
    fn start(builder: impl Builder, debounce: Duration, sender: Sender<Message>) -> Scheduler {
        let shared = Arc::new(Shared { pending: Mutex::new(Pending::default()), wake: Condvar::new(), debounce });
        let thread = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("fastex-build".to_string())
                .spawn(move || build_loop(builder, &shared, &sender))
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

fn build_loop(mut builder: impl Builder, shared: &Shared, sender: &Sender<Message>) {
    let mut built = 0;
    loop {
        let project = {
            let mut pending = shared.lock();
            loop {
                if pending.stopping {
                    return;
                }
                match &pending.project {
                    Some(project) if project.generation > built => {
                        let quiet_for = pending.last_change.map_or(Duration::MAX, |t| t.elapsed());
                        if quiet_for >= shared.debounce {
                            break project.clone();
                        }
                        pending = shared
                            .wake
                            .wait_timeout(pending, shared.debounce - quiet_for)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                    _ => {
                        pending = shared.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
                    }
                }
            }
        };
        let cancelled = || {
            let pending = shared.lock();
            pending.stopping
                || pending.project.as_ref().is_some_and(|p| p.generation > project.generation)
                    && shared.settled(&pending)
        };
        let started = Instant::now();
        let outcome = builder.build(&project, &cancelled);
        built = project.generation;
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        match outcome {
            BuildOutcome::Built(summary) => log(
                sender,
                MessageType::LOG,
                format!("fastex: built {} in {elapsed:.0} ms: {summary}", project.main.display()),
            ),
            BuildOutcome::Cancelled => {
                log(sender, MessageType::LOG, format!("fastex: superseded a build after {elapsed:.0} ms"))
            }
            BuildOutcome::Failed(error) => {
                log(sender, MessageType::ERROR, format!("fastex: cannot build {}: {error}", project.main.display()))
            }
        }
    }
}
