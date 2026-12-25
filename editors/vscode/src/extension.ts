import { randomBytes } from "node:crypto";
import { accessSync, constants, realpathSync } from "node:fs";
import * as path from "node:path";
import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";

const VIEW_TYPE = "fastex.preview";
const LOG_SCHEME = "fastex-log";
const FORWARD_DELAY_MS = 150;
const OWN_JUMP_MS = 600;

let client: LanguageClient | undefined;
let serverReady: Promise<void> = Promise.resolve();
let panel: vscode.WebviewPanel | undefined;
let previewUrl: string | undefined;
let lastEditorColumn: vscode.ViewColumn | undefined;
let lastJump = 0;
let forwardTimer: NodeJS.Timeout | undefined;
let following = true;

const logChanged = new vscode.EventEmitter<vscode.Uri>();
const logUri = vscode.Uri.from({ scheme: LOG_SCHEME, path: "/fastex build.log" });

interface ClientBundle {
  styles: string[];
  scripts: string[];
}

interface MadePdf {
  path: string;
  errors?: string[];
}

interface SourceMessage {
  type: "revealSource";
  file: string;
  line: number;
  column: number | null;
}

type WebviewMessage =
  | { type: "openLog" }
  | { type: "copy"; text: string }
  | SourceMessage;

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  context.subscriptions.push(
    vscode.commands.registerCommand("fastex.openPreview", openPreview),
    vscode.commands.registerCommand("fastex.makePdf", makePdf),
    vscode.commands.registerCommand("fastex.toggleFollowing", toggleFollowing),
    vscode.commands.registerCommand("fastex.showLog", showLog),
    vscode.commands.registerCommand("fastex.restartServer", restartServer),
    vscode.window.registerWebviewPanelSerializer(VIEW_TYPE, {
      async deserializeWebviewPanel(restored: vscode.WebviewPanel) {
        adopt(restored);
        await serverReady;
        await showPreviewIn(restored);
      },
    }),
    vscode.workspace.registerTextDocumentContentProvider(LOG_SCHEME, {
      onDidChange: logChanged.event,
      provideTextDocumentContent: fetchLog,
    }),
    vscode.workspace.onDidChangeConfiguration(event => {
      if (event.affectsConfiguration("fastex.languageFeatures")) void restartServer();
      if (event.affectsConfiguration("fastex.debug")) {
        void panel?.webview.postMessage({ type: "config", debug: debugMode() });
      }
    }),
    vscode.window.onDidChangeActiveTextEditor(editor => {
      if (editor && editor.viewColumn !== undefined) lastEditorColumn = editor.viewColumn;
    }),
    vscode.window.onDidChangeTextEditorSelection(scheduleForwardSearch),
  );
  lastEditorColumn = vscode.window.activeTextEditor?.viewColumn;
  serverReady = startServer();
  await serverReady;
  await warnAboutDuplicates(context);
}

const TEXLAB = "efoerster.texlab";
const DUPLICATES_NOTICE = "fastex.duplicatesNoticeShown";

/** Says once that texlab answers the same requests, so the user sees two of each. */
async function warnAboutDuplicates(context: vscode.ExtensionContext): Promise<void> {
  const languageFeatures = vscode.workspace.getConfiguration("fastex").get<boolean>("languageFeatures", true);
  if (!languageFeatures || !vscode.extensions.getExtension(TEXLAB)) return;
  if (context.globalState.get<boolean>(DUPLICATES_NOTICE, false)) return;
  await context.globalState.update(DUPLICATES_NOTICE, true);
  void vscode.window.showInformationMessage(
    "fastex now provides LaTeX language features from its own run of the document. texlab is also installed, " +
      "so hovers, completions and diagnostics appear twice: disable texlab for this workspace, " +
      'or set "fastex.languageFeatures" to false to keep only fastex\'s preview.',
  );
}

export async function deactivate(): Promise<void> {
  await client?.stop();
  client = undefined;
}

function debugMode(): boolean {
  return vscode.workspace.getConfiguration("fastex").get<boolean>("debug", false);
}

function mainDocument(configured: string): string | undefined {
  if (configured === "") return undefined;
  if (path.isAbsolute(configured)) return configured;
  const folder = vscode.workspace.workspaceFolders?.[0];
  return folder ? path.join(folder.uri.fsPath, configured) : configured;
}

function unlessEmpty(configured: string): string | undefined {
  return configured === "" ? undefined : configured;
}

function isExecutable(file: string): boolean {
  try {
    accessSync(file, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/** The executable `configured` names: a path as it is, a bare name looked up on PATH. */
function resolveExecutable(configured: string): string | undefined {
  if (configured.includes(path.sep)) return isExecutable(configured) ? configured : undefined;
  const dirs = (process.env.PATH ?? "").split(path.delimiter).filter((dir) => dir !== "");
  return dirs.map((dir) => path.join(dir, configured)).find(isExecutable);
}

async function startServer(): Promise<void> {
  const config = vscode.workspace.getConfiguration("fastex");
  const configured = config.get<string>("path", "fastex");
  const command = resolveExecutable(configured);
  if (command === undefined) {
    const where = configured.includes(path.sep)
      ? "which is not an executable file"
      : "which is not on the PATH of this VS Code window";
    vscode.window.showErrorMessage(
      `fastex cannot start: the setting "fastex.path" is "${configured}", ${where}. ` +
        `Set "fastex.path" to the absolute path of the fastex executable.`,
    );
    return;
  }
  const serverOptions: ServerOptions = {
    command,
    args: [
      "lsp",
      "--port",
      String(config.get<number>("port", 0)),
      "--engine",
      config.get<string>("engine", "fastex"),
    ],
    transport: TransportKind.stdio,
  };
  const clientOptions: LanguageClientOptions = {
    documentSelector: [
      { scheme: "file", language: "latex" },
      { scheme: "file", language: "tex" },
      { scheme: "file", language: "bibtex" },
    ],
    initializationOptions: {
      debounceMs: config.get<number>("debounceMs", 15),
      main: mainDocument(config.get<string>("main", "")),
      format: unlessEmpty(config.get<string>("format", "")),
      outputDirectory: unlessEmpty(config.get<string>("outputDirectory", "")),
      languageFeatures: config.get<boolean>("languageFeatures", true),
    },
    outputChannelName: "fastex",
  };
  client = new LanguageClient("fastex", "fastex", serverOptions, clientOptions);
  previewUrl = undefined;
  try {
    await client.start();
  } catch (error) {
    client = undefined;
    vscode.window.showErrorMessage(
      `fastex could not start (${error}). Set "fastex.path" to the fastex executable.`,
    );
  }
}

async function restartServer(): Promise<void> {
  await client?.stop();
  client = undefined;
  serverReady = startServer();
  await serverReady;
  if (panel) await showPreviewIn(panel);
}

async function openPreview(): Promise<void> {
  if (panel) {
    panel.reveal(vscode.ViewColumn.Beside, true);
    return;
  }
  const created = vscode.window.createWebviewPanel(
    VIEW_TYPE,
    "fastex Preview",
    { viewColumn: vscode.ViewColumn.Beside, preserveFocus: true },
    { enableScripts: true, retainContextWhenHidden: true, enableFindWidget: true, localResourceRoots: [] },
  );
  adopt(created);
  await serverReady;
  await showPreviewIn(created);
}

function isSource(document: vscode.TextDocument): boolean {
  return document.uri.scheme === "file" && ["latex", "tex", "bibtex"].includes(document.languageId);
}

async function makePdf(): Promise<void> {
  const document = vscode.window.activeTextEditor?.document;
  if (!document || !isSource(document) || document.languageId === "bibtex") {
    void vscode.window.showWarningMessage("fastex makes a PDF of the document in the active editor; open a TeX file first.");
    return;
  }
  for (const source of vscode.workspace.textDocuments.filter(d => d.isDirty && isSource(d))) {
    if (!(await source.save())) {
      void vscode.window.showErrorMessage(`fastex made no PDF, because ${source.uri.fsPath} could not be saved.`);
      return;
    }
  }
  await serverReady;
  const server = client;
  if (!server) {
    void vscode.window.showErrorMessage("fastex made no PDF: its server is not running. Run “fastex: Restart Server”.");
    return;
  }
  let made: MadePdf;
  try {
    made = await vscode.window.withProgress(
      { location: vscode.ProgressLocation.Window, title: "fastex: making the PDF" },
      () => server.sendRequest<MadePdf>("fastex/pdf", { textDocument: { uri: document.uri.toString() } }),
    );
  } catch (error) {
    reportPdfErrors("fastex made no PDF", error instanceof Error ? error.message : String(error));
    return;
  }
  await vscode.env.openExternal(vscode.Uri.file(made.path));
  if (made.errors?.length) reportPdfErrors("The PDF was made with errors", made.errors.join("\n"));
}

function reportPdfErrors(heading: string, errors: string): void {
  const output = client?.outputChannel;
  output?.appendLine(`${heading}:\n${errors}`);
  void vscode.window.showErrorMessage(`${heading}: ${errors.split("\n")[0]}`, "Show All").then(chosen => {
    if (chosen) output?.show();
  });
}

function toggleFollowing(): void {
  following = !following;
  const state = following ? "follows" : "no longer follows";
  vscode.window.setStatusBarMessage(`The fastex preview ${state} the cursor.`, 3000);
}

async function showLog(): Promise<void> {
  await serverReady;
  logChanged.fire(logUri);
  await vscode.window.showTextDocument(logUri, { preview: true, viewColumn: editorColumn() });
}

function adopt(target: vscode.WebviewPanel): void {
  panel = target;
  target.webview.options = { enableScripts: true, localResourceRoots: [] };
  target.onDidDispose(() => {
    if (panel === target) panel = undefined;
  });
  target.webview.onDidReceiveMessage((message: WebviewMessage) => handleMessage(message));
}

async function serverUrl(): Promise<string | undefined> {
  if (!client) return undefined;
  if (!previewUrl) {
    const { url } = await client.sendRequest<{ url: string }>("fastex/preview");
    previewUrl = url;
  }
  return previewUrl;
}

async function showPreviewIn(target: vscode.WebviewPanel): Promise<void> {
  const url = await serverUrl().catch(() => undefined);
  if (!url) {
    target.webview.html = notice("The fastex server is not running. Run “fastex: Restart Server” once it is installed.");
    return;
  }
  let bundle: ClientBundle;
  try {
    const response = await fetch(new URL("client.json", url));
    if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
    bundle = (await response.json()) as ClientBundle;
  } catch (error) {
    target.webview.html = notice(`The preview server at ${url} did not send its client: ${error}`);
    return;
  }
  const external = await vscode.env.asExternalUri(vscode.Uri.parse(url));
  const base = external.toString(true).replace(/\/?$/, "/");
  const socket = new URL("ws", base);
  socket.protocol = socket.protocol === "https:" ? "wss:" : "ws:";
  target.webview.html = previewHtml(bundle, {
    vscode: true,
    socket: socket.toString(),
    base,
    debug: debugMode(),
  });
}

function previewHtml(bundle: ClientBundle, config: Record<string, unknown>): string {
  const nonce = randomBytes(18).toString("base64");
  const socket = new URL(String(config.socket));
  const connect = `${socket.protocol}//${socket.host}`;
  const inline = (source: string) => source.replace(/<\/(script|style)/gi, "<\\/$1");
  const styles = bundle.styles.map(css => `<style nonce="${nonce}">${inline(css)}</style>`).join("\n");
  const scripts = bundle.scripts.map(js => `<script nonce="${nonce}">${inline(js)}</script>`).join("\n");
  return `<!doctype html>
<html lang="en" class="vscode">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; style-src-attr 'unsafe-inline'; script-src 'nonce-${nonce}'; connect-src ${connect}; img-src data:;">
<meta name="viewport" content="width=device-width, initial-scale=1">
${styles}
</head>
<body>
<script nonce="${nonce}">window.fastexConfig = ${inline(JSON.stringify(config))};</script>
${scripts}
</body>
</html>`;
}

function notice(text: string): string {
  const escaped = text.replace(/[&<>]/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" })[c] ?? c);
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline';">
<style>body { padding: 1em; color: var(--vscode-descriptionForeground); font-family: var(--vscode-font-family); }</style>
</head>
<body><p>${escaped}</p></body>
</html>`;
}

async function handleMessage(message: WebviewMessage): Promise<void> {
  switch (message.type) {
    case "copy":
      await vscode.env.clipboard.writeText(message.text);
      break;
    case "openLog":
      await showLog();
      break;
    case "revealSource":
      await revealSource(message);
      break;
  }
}

async function fetchLog(): Promise<string> {
  const url = await serverUrl().catch(() => undefined);
  if (!url) return "The fastex server is not running.";
  try {
    const response = await fetch(new URL("log", url));
    return await response.text();
  } catch (error) {
    return `Could not fetch the build log from ${url}: ${error}`;
  }
}

function editorColumn(): vscode.ViewColumn {
  return lastEditorColumn ?? vscode.ViewColumn.One;
}

function samePath(a: string, b: string): boolean {
  if (a === b) return true;
  try {
    return realpathSync(a) === realpathSync(b);
  } catch {
    return false;
  }
}

function utf8Prefix(text: string, bytes: number): number {
  const encoded = Buffer.from(text, "utf8");
  return encoded.subarray(0, Math.min(bytes, encoded.length)).toString("utf8").length;
}

async function revealSource(source: SourceMessage): Promise<void> {
  const open = vscode.workspace.textDocuments.find(d => d.uri.scheme === "file" && samePath(d.uri.fsPath, source.file));
  const document = open ?? (await vscode.workspace.openTextDocument(vscode.Uri.file(source.file)));
  const line = Math.min(Math.max(source.line - 1, 0), document.lineCount - 1);
  const text = document.lineAt(line).text;
  const character =
    source.column === null ? document.lineAt(line).firstNonWhitespaceCharacterIndex : utf8Prefix(text, source.column);
  const position = new vscode.Position(line, character);
  const visible = vscode.window.visibleTextEditors.find(e => e.document === document && e.viewColumn !== panel?.viewColumn);
  lastJump = Date.now();
  const editor = await vscode.window.showTextDocument(document, {
    viewColumn: visible?.viewColumn ?? editorColumn(),
    selection: new vscode.Range(position, position),
    preserveFocus: false,
  });
  editor.revealRange(new vscode.Range(position, position), vscode.TextEditorRevealType.InCenterIfOutsideViewport);
}

function scheduleForwardSearch(event: vscode.TextEditorSelectionChangeEvent): void {
  const document = event.textEditor.document;
  if (!following || !panel || !panel.visible || document.uri.scheme !== "file") return;
  if (document.languageId !== "latex" && document.languageId !== "tex") return;
  if (Date.now() - lastJump < OWN_JUMP_MS) return;
  if (forwardTimer) clearTimeout(forwardTimer);
  forwardTimer = setTimeout(() => {
    const active = event.textEditor.selection.active;
    const prefix = document.lineAt(active.line).text.slice(0, active.character);
    void panel?.webview.postMessage({
      type: "forward",
      file: document.uri.fsPath,
      line: active.line + 1,
      column: Buffer.byteLength(prefix, "utf8"),
    });
  }, FORWARD_DELAY_MS);
}
