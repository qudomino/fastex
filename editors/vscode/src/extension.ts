import * as path from "node:path";
import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";

let client: LanguageClient | undefined;
let panel: vscode.WebviewPanel | undefined;

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  context.subscriptions.push(
    vscode.commands.registerCommand("fastex.openPreview", openPreview),
    vscode.commands.registerCommand("fastex.restartServer", restartServer),
  );
  await startServer();
}

export async function deactivate(): Promise<void> {
  await client?.stop();
  client = undefined;
}

function mainDocument(configured: string): string | undefined {
  if (configured === "") return undefined;
  if (path.isAbsolute(configured)) return configured;
  const folder = vscode.workspace.workspaceFolders?.[0];
  return folder ? path.join(folder.uri.fsPath, configured) : configured;
}

async function startServer(): Promise<void> {
  const config = vscode.workspace.getConfiguration("fastex");
  const serverOptions: ServerOptions = {
    command: config.get<string>("path", "fastex"),
    args: [
      "lsp",
      "--port",
      String(config.get<number>("port", 0)),
      "--engine",
      config.get<string>("engine", "auto"),
    ],
    transport: TransportKind.stdio,
  };
  const clientOptions: LanguageClientOptions = {
    documentSelector: [
      { scheme: "file", language: "latex" },
      { scheme: "file", language: "tex" },
    ],
    initializationOptions: {
      debounceMs: config.get<number>("debounceMs", 80),
      main: mainDocument(config.get<string>("main", "")),
    },
    outputChannelName: "fastex",
  };
  client = new LanguageClient("fastex", "fastex Preview", serverOptions, clientOptions);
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
  await startServer();
  if (panel) await showPreviewIn(panel);
}

async function openPreview(): Promise<void> {
  if (panel) {
    panel.reveal(vscode.ViewColumn.Beside, true);
    return;
  }
  panel = vscode.window.createWebviewPanel(
    "fastex.preview",
    "fastex Preview",
    { viewColumn: vscode.ViewColumn.Beside, preserveFocus: true },
    { enableScripts: true, retainContextWhenHidden: true },
  );
  panel.onDidDispose(() => (panel = undefined));
  await showPreviewIn(panel);
}

async function showPreviewIn(target: vscode.WebviewPanel): Promise<void> {
  if (!client) {
    target.webview.html = page("<p>The fastex server is not running.</p>", "");
    return;
  }
  const { url } = await client.sendRequest<{ url: string }>("fastex/preview");
  const external = await vscode.env.asExternalUri(vscode.Uri.parse(url));
  const origin = `${external.scheme}://${external.authority}`;
  target.webview.html = page(`<iframe src="${external.toString(true)}"></iframe>`, origin);
}

function page(body: string, frameOrigin: string): string {
  const frames = frameOrigin === "" ? "'none'" : frameOrigin;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; frame-src ${frames}; style-src 'unsafe-inline';">
<style>
  html, body { margin: 0; padding: 0; height: 100%; overflow: hidden; }
  iframe { border: 0; width: 100%; height: 100%; display: block; }
  p { padding: 1em; }
</style>
</head>
<body>${body}</body>
</html>`;
}
