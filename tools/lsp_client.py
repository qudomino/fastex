"""A language client over stdio for the tools that question TeX language servers."""

import json
import os
import subprocess
import threading
import time
from pathlib import Path

CAPABILITIES = {
    "general": {"positionEncodings": ["utf-16"]},
    "window": {"showDocument": {"support": True}, "workDoneProgress": True},
    "workspace": {
        "semanticTokens": {"refreshSupport": True},
        "inlayHint": {"refreshSupport": True},
        "workspaceEdit": {"documentChanges": True},
    },
    "textDocument": {
        "completion": {
            "completionItem": {
                "snippetSupport": True,
                "documentationFormat": ["markdown", "plaintext"],
                "insertReplaceSupport": True,
                "labelDetailsSupport": True,
            },
            "completionList": {"itemDefaults": ["editRange", "insertTextFormat"]},
        },
        "documentSymbol": {"hierarchicalDocumentSymbolSupport": True},
        "hover": {"contentFormat": ["markdown", "plaintext"]},
        "publishDiagnostics": {"relatedInformation": True},
        "rename": {"prepareSupport": True},
        "definition": {"linkSupport": True},
    },
}


class ServerDied(Exception):
    pass


class Server:
    """A running server. Requests are answered in any order; diagnostics and log
    and shown messages are kept as they arrive."""

    def __init__(self, name, command, root, options=None, env=None, stderr=subprocess.DEVNULL):
        self.name = name
        self.process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, cwd=root,
            env=dict(os.environ, **(env or {})),
        )
        self.next_id = 1
        self.replies = {}
        self.logs = []
        self.shown = []
        self.diagnostics = {}
        self.dead = False
        self.condition = threading.Condition()
        self.sending = threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()
        reply, _ = self.reply_to(
            "initialize",
            {
                "processId": os.getpid(),
                "rootUri": Path(root).as_uri(),
                "capabilities": CAPABILITIES,
                "initializationOptions": options or {},
            },
        )
        self.capabilities = reply["result"]["capabilities"]
        self.notify("initialized", {})

    def read(self):
        out = self.process.stdout
        while True:
            length = None
            while True:
                line = out.readline()
                if not line:
                    with self.condition:
                        self.dead = True
                        self.condition.notify_all()
                    return
                line = line.decode().strip()
                if not line:
                    break
                if line.lower().startswith("content-length:"):
                    length = int(line.split(":")[1])
            body = out.read(length)
            arrived = time.monotonic()
            message = json.loads(body)
            method = message.get("method")
            with self.condition:
                if "id" in message and method is None:
                    self.replies[message["id"]] = (message, arrived, length)
                elif method == "window/logMessage":
                    self.logs.append((message["params"]["type"], message["params"]["message"]))
                elif method == "window/showMessage":
                    self.shown.append(message["params"]["message"])
                elif method == "textDocument/publishDiagnostics":
                    self.diagnostics[message["params"]["uri"]] = message["params"]["diagnostics"]
                self.condition.notify_all()
            if "id" in message and method is not None:
                result = [{}] if method == "workspace/configuration" else None
                self.send({"jsonrpc": "2.0", "id": message["id"], "result": result})

    def memory(self):
        """The most memory the server has had at a time, in kilobytes (Linux only)."""
        status = Path(f"/proc/{self.process.pid}/status").read_text()
        return next(int(line.split()[1]) for line in status.splitlines() if line.startswith("VmHWM"))

    def send(self, message):
        body = json.dumps(message).encode()
        try:
            with self.sending:
                self.process.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
                self.process.stdin.flush()
        except (BrokenPipeError, ValueError):
            self.dead = True

    def notify(self, method, params):
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    def ask(self, method, params):
        """Sends a request and returns what `answer` needs to wait for its reply."""
        i = self.next_id
        self.next_id += 1
        started = time.monotonic()
        self.send({"jsonrpc": "2.0", "id": i, "method": method, "params": params})
        return i, method, started

    def answer(self, asked, timeout=60):
        """The whole reply, error included, and the milliseconds it took."""
        i, method, started = asked
        deadline = time.monotonic() + timeout
        with self.condition:
            while i not in self.replies:
                if self.dead:
                    raise ServerDied(f"{self.name} exited before answering {method}")
                if time.monotonic() > deadline:
                    raise TimeoutError(f"{self.name}: no reply to {method} within {timeout} s")
                self.condition.wait(0.5)
            reply, arrived, length = self.replies.pop(i)
        self.last_length = length
        return reply, (arrived - started) * 1000

    def reply_to(self, method, params, timeout=60):
        return self.answer(self.ask(method, params), timeout)

    def request(self, method, params, timeout=60):
        reply, ms = self.reply_to(method, params, timeout)
        return reply.get("result"), ms

    def count_logs(self, *prefixes):
        with self.condition:
            return sum(1 for _, text in self.logs if text.startswith(prefixes))

    def wait_until(self, holds, timeout=120):
        """Whether `holds()` became true within `timeout` seconds."""
        deadline = time.monotonic() + timeout
        with self.condition:
            while not holds():
                if self.dead:
                    raise ServerDied(f"{self.name} exited")
                if time.monotonic() > deadline:
                    return False
                self.condition.wait(0.2)
        return True

    def wait_for_log(self, prefix, count, timeout=120):
        def logged():
            return sum(1 for _, text in self.logs if text.startswith(prefix)) >= count

        if not self.wait_until(logged, timeout):
            raise TimeoutError(f"{self.name}: no log message {prefix!r} within {timeout} s")

    def stop(self):
        try:
            self.reply_to("shutdown", None, 20)
            self.notify("exit", None)
            self.process.wait(20)
        except (TimeoutError, ServerDied, subprocess.TimeoutExpired):
            pass
        self.process.kill()
        self.process.wait()
