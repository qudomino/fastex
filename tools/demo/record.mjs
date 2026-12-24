// Records docs/images/preview.gif: Neovim with fastex's preview beside it.
//
//   npm install --prefix DIR @xterm/xterm
//   node tools/demo/record.mjs DIR/node_modules/@xterm/xterm docs/images/preview.gif
//
// Needs Node 22, Neovim 0.12, Google Chrome, Python 3, ffmpeg and an installed fastex. No window opens.
// FASTEX_BIN and CHROME name other programs than the default ones.
import { spawn, spawnSync } from "node:child_process";
import {
  copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync,
} from "node:fs";
import { once } from "node:events";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const [xterm, output] = process.argv.slice(2).map((path) => resolve(path));
const chrome = process.env.CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const [columns, rows, width, height] = [50, 17, 920, 350];
const work = realpathSync(mkdtempSync(join(tmpdir(), "fastex-demo-")));
const urlFile = join(work, "url");
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

async function until(what, condition) {
  for (let i = 0; i < 600; i++) {
    const value = await condition();
    if (value) return value;
    await sleep(50);
  }
  throw new Error(`waited 30 s for ${what}`);
}

copyFileSync(join(here, "demo.tex"), join(work, "demo.tex"));
writeFileSync(join(work, "fastex.toml"), 'main = "demo.tex"\n');

let editor;
const startEditor = () => spawn(
  "python3",
  [join(here, "terminal.py"), columns, rows, "nvim", "--clean", "-u", join(here, "init.lua"), "demo.tex"],
  {
    cwd: work,
    env: {
      ...process.env,
      FASTEX_BIN: process.env.FASTEX_BIN ?? "fastex",
      FASTEX_PLUGIN: resolve(here, "../../editors/nvim"),
      FASTEX_URL_FILE: urlFile,
    },
    stdio: ["pipe", "pipe", "inherit"],
  },
);

const page = `<!doctype html><link rel="stylesheet" href="/xterm.css"><script src="/xterm.js"></script>
<style>
  body { margin: 0; display: flex; height: ${height}px; background: #14161b }
  #editor { width: 505px; padding: 10px; box-sizing: border-box }
  iframe { flex: 1; border: 0; background: #fff }
</style>
<div id="editor"></div><iframe></iframe>
<script>
  const terminal = new Terminal({ cols: ${columns}, rows: ${rows}, fontSize: 16, fontFamily: "Menlo, monospace",
    theme: { background: "#14161b" } });
  terminal.open(document.getElementById("editor"));
  terminal.onData((data) => fetch("/input", { method: "POST", body: data }));
  new EventSource("/output").onmessage = (event) =>
    terminal.write(Uint8Array.from(atob(event.data), (c) => c.charCodeAt(0)));
</script>`;

const server = createServer((request, response) => {
  if (request.url === "/output") {
    response.writeHead(200, { "Content-Type": "text/event-stream" });
    editor = startEditor();
    editor.stdout.on("data", (data) => response.write(`data: ${data.toString("base64")}\n\n`));
  } else if (request.url === "/input") {
    request.on("data", (data) => editor.stdin.write(data)).on("end", () => response.end());
  } else if (request.url === "/xterm.js") {
    response.end(readFileSync(join(xterm, "lib/xterm.js")));
  } else if (request.url === "/xterm.css") {
    response.setHeader("Content-Type", "text/css");
    response.end(readFileSync(join(xterm, "css/xterm.css")));
  } else {
    response.setHeader("Content-Type", "text/html; charset=utf-8");
    response.end(page);
  }
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));

const browser = spawn(
  chrome,
  ["--headless", "--disable-gpu", `--user-data-dir=${join(work, "chrome")}`, "--remote-debugging-port=0",
    `--window-size=${width},${height}`, "about:blank"],
  { stdio: ["ignore", "ignore", "pipe"] },
);
process.on("exit", () => [editor, browser].forEach((child) => child?.kill()));
let messages = "";
browser.stderr.on("data", (data) => (messages += data));
const endpoint = await until("Chrome", () => messages.match(/ws:\/\/\S+/)?.[0]);
const targets = await (await fetch(`http://${new URL(endpoint).host}/json`)).json();
const socket = new WebSocket(targets.find((target) => target.type === "page").webSocketDebuggerUrl);
await new Promise((done) => (socket.onopen = done));
const waiting = new Map();
const frames = [];
let sent = 0;
const send = (method, params = {}) =>
  new Promise((done) => {
    waiting.set(++sent, done);
    socket.send(JSON.stringify({ id: sent, method, params }));
  });
socket.onmessage = ({ data }) => {
  const message = JSON.parse(data);
  if (message.id) return waiting.get(message.id)(message.result);
  if (message.method !== "Page.screencastFrame") return;
  frames.push({ time: message.params.metadata.timestamp, image: message.params.data });
  send("Page.screencastFrameAck", { sessionId: message.params.sessionId });
};
await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
await send("Page.enable");
await send("Page.navigate", { url: `http://127.0.0.1:${server.address().port}/` });
await until("Neovim", () => editor);
await sleep(1000);

async function type(text, pause = 110) {
  for (const key of text) {
    editor.stdin.write(key);
    await sleep(pause);
  }
}

await type("\\p");
const preview = await until("the preview", () => existsSync(urlFile) && readFileSync(urlFile, "utf8").trim());
await send("Runtime.evaluate", { expression: `document.querySelector("iframe").src = ${JSON.stringify(preview)}` });
const lastLine = new URL(`forward?file=${join(work, "demo.tex")}&line=11`, preview);
await until("the first page", async () => {
  const reply = await fetch(lastLine);
  return reply.ok && (await reply.json()).targets.length > 0;
});
await sleep(1000);
await type("11Go");
await send("Page.startScreencast", { format: "png" });
await sleep(900);
await type("It satisfies the triangle inequality\n\\[ \\norm{x + y} \\le \\norm{x} + \\norm{y}. \\]");
await sleep(2200);
await send("Page.stopScreencast");

mkdirSync(join(work, "frames"));
const list = frames.map(({ image, time }, i) => {
  const name = join(work, "frames", `${String(i).padStart(4, "0")}.png`);
  writeFileSync(name, Buffer.from(image, "base64"));
  return `file '${name}'\nduration ${(frames[i + 1]?.time ?? time + 2) - time}`;
});
writeFileSync(join(work, "frames.txt"), `ffconcat version 1.0\n${list.join("\n")}\n`);
const { status } = spawnSync(
  "ffmpeg",
  ["-y", "-v", "error", "-f", "concat", "-safe", "0", "-i", join(work, "frames.txt"), "-vf",
    "fps=12,split[a][b];[a]palettegen=max_colors=64[p];[b][p]paletteuse=dither=none:diff_mode=rectangle", output],
  { stdio: "inherit" },
);
const stopped = [once(editor, "exit"), once(browser, "exit")];
editor.kill();
browser.kill();
await Promise.all(stopped);
rmSync(work, { recursive: true, maxRetries: 5 });
process.exit(status);
