import http.server
import json
from pathlib import Path
import re
import sys
import threading
import time

import pexpect
import pyte

BINARY = Path(sys.argv[1]).resolve()

COPY_URL = (
    "https://auth.example.test/connect?state=A%2FB&return=%2Fhelp&tracking="
    + "a" * 128 + "#done"
)
BARE_URL = "https://example.test/docs/path(part)"
FENCED_REPLY = (
    "````markdown\n# Fenced response\n\n"
    "```rust\nfn sample() {\n    println!(\"keeps indentation\");\n}\n```\n\n"
    "| Item | State |\n| --- | --- |\n| Node | Ready |\n\n"
    f"[Authentication link]({COPY_URL})\n\n"
    f"Reference ({BARE_URL}).\n"
    "````"
)
MARKDOWN_EXAMPLE = (
    "Here is the example.\n\n"
    "```markdown\n# Example heading\n\n"
    "**Bold marker**, *Italic marker*, and `inline value`.\n\n"
    "- A bullet marker\n\n"
    "| Item | State |\n| --- | --- |\n| Node | Ready |\n\n"
    "```python\nprint('Hello, world!')\n```\n```\n\n"
    "After the example is **ordinary body text**."
)


def write_config(path, settings):
    def value(node):
        if isinstance(node, dict):
            return "{" + ", ".join(f"[{json.dumps(key)}] = {value(item)}" for key, item in node.items()) + "}"
        if isinstance(node, list):
            return "{" + ", ".join(value(item) for item in node) + "}" if node else "alsvith.array({})"
        if node is None:
            return "alsvith.null"
        return json.dumps(node, ensure_ascii=False)

    path.write_text("return " + value(settings) + "\n")


def connection(port, model="test-model", window=32768, **extra):
    return {
        "kind": "openai_compatible",
        "model": model,
        "base_url": f"http://127.0.0.1:{port}/v1",
        "context_window": window,
        **extra,
    }


def local_settings(port, **extra):
    return {
        "providers": {"local": connection(port, **extra)},
        "agents": {"general": {}},
        "profiles": {"general": {"agent": "general", "provider": "local"}},
    }


class Fixture(http.server.BaseHTTPRequestHandler):
    requests = []
    mcp_methods = []
    mcp_requests = []
    approved_calls = []
    foreground_seen = threading.Event()
    searches = []
    stop_long_turn = threading.Event()
    child_started = threading.Event()
    stop_child_turn = threading.Event()
    compaction_started = threading.Event()
    pause_compaction = threading.Event()
    release_compaction = threading.Event()
    reject_compaction = threading.Event()

    def do_GET(self):
        if self.path.startswith("/search?"):
            self.searches.append(self.path)
            self.send("application/json", json.dumps({"results": [
                {"title": "Release <b>notes</b>", "url": "https://example.com/notes", "content": "What changed in 2.0"},
                {"title": "Changelog", "url": "https://example.com/changes", "content": "Every change"},
            ]}).encode())
            return
        if self.path != "/v1/models":
            self.send_error(404)
            return
        self.send("application/json", json.dumps({
            "data": [
                {"id": "test-model", "display_name": "Fixture model"},
                {"id": "catalog-model", "display_name": "Catalog alternative"},
            ],
        }).encode())

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path.startswith("/mcp"):
            self.mcp(request)
            return
        self.requests.append(request)
        if self.path == "/v1/responses":
            self.send_responses_reply(request)
            return
        self.send_chat_reply(request)

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last["role"] == "user" and isinstance(last["content"], list):
            pictures = [part for part in last["content"] if part["type"] == "image_url"]
            self.chat_choice({"content": f"Fixture saw {len(pictures)} picture(s)."})
            return
        if last["content"] == "A slow background task":
            assert self.foreground_seen.wait(timeout=8)
        elif last["content"] == "Release the background task.":
            self.foreground_seen.set()
        elif last["content"] == "Prepare a long running report.":
            self.stop_long_turn.wait(timeout=15)
            return
        finish = "stop"
        if last["role"] == "tool":
            if last["tool_call_id"] == "child_agenda":
                delta = {"content": "The agenda confirms Tuesday."}
            elif last["tool_call_id"] == "delegate_check":
                delta = tool_call("second_delegate", "agents_delegate", {
                    "profile": "reviewer", "task": "Try a second child.",
                })
                finish = "tool_calls"
            elif last["tool_call_id"] == "second_delegate":
                delta = {"content": "Child summary verified."}
            elif last["tool_call_id"] == "release_steps":
                delta = {"content": "The release steps are listed."}
            elif last["tool_call_id"] == "preview_start":
                started = "preview ready" in last["content"]
                delta = {"content": "The preview server runs." if started else "The preview server did not start."}
            elif last["tool_call_id"] == "release_search":
                found = "https://example.com/notes" in last["content"]
                delta = {"content": "The search found the notes." if found else "The search found nothing."}
            elif last["tool_call_id"] == "release_done":
                delta = {"content": "Every release step is done."}
            elif last["tool_call_id"] == "disabled_edit":
                delta = {"content": "The disabled edit returned a receipt."}
            elif last["tool_call_id"] == "restored_edit":
                delta = {"content": "The restored edit returned a receipt."}
            elif last["tool_call_id"] == "profile_edit":
                delta = {"content": "The profile edit returned a receipt."}
            elif last["tool_call_id"] == "overflow_edit":
                if any(
                    "Archived agenda detail." in (message.get("content") or "")
                    for message in request["messages"]
                ):
                    self.context_rejection()
                    return
                delta = {"content": "Worksheet updated after context recovery."}
            elif "registered MCP input schema" in last["content"]:
                response = "The malformed lookup was rejected locally."
                delta = {"content": response}
            else:
                delta = {"content": "The tool returned a result."}
        elif last["content"] == "Delegate the agenda check.":
            delta = tool_call("delegate_check", "agents_delegate", {
                "profile": "reviewer", "task": "Inspect the Tuesday agenda.",
            })
            finish = "tool_calls"
        elif last["content"] == "Inspect the Tuesday agenda.":
            delta = tool_call("child_agenda", "files_read", {"path": "agenda.md"})
            finish = "tool_calls"
        elif last["content"] == "Delegate a delayed check.":
            delta = tool_call("delegate_delay", "agents_delegate", {
                "profile": "reviewer", "task": "Wait for the agenda source.",
            })
            finish = "tool_calls"
        elif last["content"] == "Wait for the agenda source.":
            self.child_started.set()
            self.stop_child_turn.wait(timeout=10)
            return
        elif last["content"] in ("Review the fixture edit.", "Run the profile edit.",
                                 "Attempt the disabled edit.", "Attempt the restored edit."):
            identifier = {
                "Review the fixture edit.": "fixture_edit",
                "Run the profile edit.": "profile_edit",
                "Attempt the disabled edit.": "disabled_edit",
                "Attempt the restored edit.": "restored_edit",
            }[last["content"]]
            delta = tool_call(identifier, "files_replace", {
                "path": "fixture.md",
                "old": "Before review.",
                "new": "Changed under review.",
            })
            finish = "tool_calls"
        elif last["content"] == "Start the preview server.":
            delta = tool_call("preview_start", "process_start", {
                "argv": ["sh", "-c", "echo preview ready; while true; do sleep 1; done"],
            })
            finish = "tool_calls"
        elif last["content"] == "Search for the release notes.":
            delta = tool_call("release_search", "web_search", {"query": "alsvith release notes"})
            finish = "tool_calls"
        elif last["content"] in ("List the release steps.", "Finish the release steps."):
            finished = last["content"] == "Finish the release steps."
            steps = [
                ("Tag the commit", "done"),
                ("Build the archive", "done" if finished else "in_progress"),
                ("Publish the release notes for every supported platform", "done" if finished else "pending"),
            ]
            delta = tool_call("release_done" if finished else "release_steps", "todo_update", {
                "items": [{"text": text, "status": status} for text, status in steps],
            })
            finish = "tool_calls"
        elif last["content"] == "Review the agenda and update its status.":
            proposals = [
                ("before", "files_read", {"path": "agenda.md"}),
                ("invalid", "files_read", {"path": "agenda.md", "lines": 0}),
                ("schedule", "files_read", {"path": "schedule.md"}),
                ("edit", "files_replace", {"path": "agenda.md", "old": "Draft agenda", "new": "Ready agenda"}),
                ("after", "files_read", {"path": "agenda.md"}),
            ]
            delta = {"tool_calls": [
                {"index": index, "id": name, "function": {"name": tool, "arguments": json.dumps(args)}}
                for index, (name, tool, args) in enumerate(proposals)
            ]}
            finish = "tool_calls"
        elif last["content"] == "Apply the reviewed worksheet edit.":
            delta = tool_call("overflow_edit", "files_replace", {
                "path": "worksheet.md", "old": "Pending review", "new": "Reviewed",
            })
            finish = "tool_calls"
        elif last["content"] == "Only this prompt exceeds the provider window.":
            self.context_rejection()
            return
        elif last["content"] in ("Review the fixture lookup.", "Test malformed lookup input."):
            query = 42 if last["content"] == "Test malformed lookup input." else "Tuesday"
            delta = {"tool_calls": [{
                "index": 0,
                "id": "fixture_lookup",
                "function": {"name": "mcp__fixture__lookup", "arguments": json.dumps({"query": query})},
            }]}
            finish = "tool_calls"
        elif last["content"] == "Wait for a slow local MCP lookup.":
            delta = tool_call("slow_stdio", "mcp__fixture__lookup", {"query": "slow"})
            finish = "tool_calls"
        elif last["content"] == "Compare status in a table.":
            delta = {"content": (
                "| OS | API | DB | CI | UI | VM | DNS | MCP |\n"
                "| --- | --- | --- | --- | --- | --- | --- | --- |\n"
                "| OK | OK | OK | OK | OK | OK | OK | OK |\n\n"
                "| Item | Detail |\n| --- | --- |\n| Read | First line<br>Second line |"
            )}
        elif last["content"] == "Show a long Markdown table.":
            head = "| Metric | Value |\n| --- | ---: |\n"
            rows = "\n".join(f"| Metric row {index:02} | {index} |" for index in range(1, 63))
            delta = {"content": head + rows}
        elif last["content"] == "Show Markdown styling.":
            delta = {"content": (
                "# Primary heading\n\n## Secondary heading\n\n"
                "**Bold text** and *italic text* plus `inline()`.\n\n"
                "- First bullet\n  - Second bullet\n\n> Quoted example\n\n"
                "```rust\nlet count = 2;\nprint(count);\n```\n\n"
                "| Field | Status |\n| --- | --- |\n| Build | Passed |\n\n---\n"
            )}
        elif last["content"] == "Show the fenced table and links.":
            delta = {"content": FENCED_REPLY}
        elif last["content"] == "Show one Markdown example with code and a table.":
            delta = {"content": MARKDOWN_EXAMPLE}
        elif last["content"].startswith("Identify the open assumptions"):
            delta = {"content": "The plan alias reached the model."}
        elif last["content"] == "Save the findings for tomorrow.":
            delta = {"content": "Findings saved for tomorrow."}
        elif last["content"] == "Apply the quoted path.":
            delta = {"content": "Quoted path applied."}
        elif last["content"] == "Start the archive planning discussion.":
            delta = {"content": "The Aurora archive pin is 418."}
        elif last["content"] == "Plan the Nimbus reading group.":
            delta = {"content": "Mira leads the Tuesday reading group. " + "Archived agenda detail. " * 420}
        elif last["content"].startswith("Earlier conversation records."):
            if self.pause_compaction.is_set():
                self.compaction_started.set()
                self.release_compaction.wait(timeout=10)
                return
            if self.reject_compaction.is_set():
                self.send_error(503)
                return
            delta = {"content": "Mira leads Nimbus on Tuesday."}
        elif last["content"] == "Who coordinates Nimbus?":
            delta = {"content": "Mira is the coordinator."}
        elif last["content"] == "When is the Nimbus group meeting?":
            delta = {"content": "The reading group meets Tuesday."}
        elif last["content"] == "Back on the original model.":
            delta = {"content": "Original connection resumed."}
        elif last["content"] == "Archive planning discussion.":
            delta = {"content": "The quarterly budget is approved."}
        else:
            delta = {"content": "Fixture response."}
        self.chat_choice(delta, finish)

    def chat_choice(self, delta, finish="stop", usage=None):
        events = [
            {"choices": [{"delta": delta, "finish_reason": None}]},
            {"choices": [{"delta": {}, "finish_reason": finish}]},
        ]
        if usage is not None:
            events.append({"choices": [], "usage": usage})
        data = ("".join(f"data: {json.dumps(event)}\n\n" for event in events)
                + "data: [DONE]\n\n").encode()
        self.send("text/event-stream", data)

    def mcp(self, request):
        result = {"resultType": "complete"}
        self.mcp_methods.append(request["method"])
        self.mcp_requests.append((self.path, request["method"], dict(self.headers.items())))
        if request["method"] == "server/discover":
            capabilities = ({"tools": {}, "prompts": {}, "resources": {}} if self.path == "/mcp-prompts"
                            else {"tools": {}})
            result.update(supportedVersions=["2026-07-28"], capabilities=capabilities)
        elif request["method"] == "tools/list":
            result["tools"] = [{
                "name": "lookup",
                "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}},
                                "required": ["query"]},
                "outputSchema": {"type": "object", "properties": {"exists": {"type": "boolean"}},
                                 "required": ["exists"]},
            }]
            if self.path == "/mcp-profile":
                result["tools"].append({
                    "name": "ignored",
                    "inputSchema": {"type": "object", "properties": {}},
                })
        elif request["method"] == "prompts/list":
            result["prompts"] = [
                {"name": "review", "description": "Review one part of the release",
                 "arguments": [{"name": "focus", "required": True}, {"name": "tone"}]},
                {"name": "assistant-voice", "description": "Speaks for the assistant"},
            ]
        elif request["method"] == "resources/list":
            result["resources"] = [
                {"uri": "file:///library/plan.md", "name": "plan", "description": "The release plan"},
                {"uri": "file:///library/logo.png", "name": "logo"},
            ]
        elif request["method"] == "resources/read":
            uri = request["params"]["uri"]
            content = ({"uri": uri, "text": "Ship the release on Friday.\nTell the team.\n"}
                       if uri.endswith(".md") else {"uri": uri, "blob": "iVBORw0KGgo="})
            result["contents"] = [content]
        elif request["method"] == "prompts/get":
            params = request["params"]
            if params["name"] == "assistant-voice":
                result["messages"] = [{"role": "assistant", "content": {"type": "text", "text": "Agreed."}}]
            else:
                arguments = params["arguments"]
                tone = f" in a {arguments['tone']} tone" if "tone" in arguments else ""
                text = f"Review the release {arguments['focus']}{tone}."
                result["messages"] = [{"role": "user", "content": {"type": "text", "text": text}}]
        elif request["method"] == "tools/call":
            self.approved_calls.append(request["params"])
            result["content"] = [{"type": "text", "text": "The fixture entry exists."}]
            result["structuredContent"] = {"exists": True}
        else:
            raise AssertionError(request["method"])
        body = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode()
        self.send("application/json", body)

    def send_responses_reply(self, request):
        last = request["input"][-1]
        if last.get("content") == "Check the report with high effort.":
            output = [{
                "type": "function_call",
                "call_id": "effort_read",
                "name": "files_read",
                "arguments": json.dumps({"path": "report.md"}),
            }]
        else:
            answer = (
                "The report was read." if last.get("type") == "function_call_output"
                else "The effort response is ready."
            )
            output = [{
                "type": "message",
                "content": [{"type": "output_text", "text": answer}],
            }]
        event = {
            "type": "response.completed",
            "response": {"status": "completed", "output": output},
        }
        self.send("text/event-stream", f"data: {json.dumps(event)}\n\n".encode())

    def context_rejection(self):
        error = {
            "error": {
                "code": "context_length_exceeded",
                "message": "Untrusted provider detail: ALSVITH_OVERFLOW_FIXTURE_MARKER",
            },
        }
        self.send("application/json", json.dumps(error).encode(), status=400)

    def send(self, content_type, data, *, status=200):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


class Display:
    def __init__(self, width, height):
        self.screen = pyte.Screen(width, height)
        self.stream = pyte.Stream(self.screen)
        self.bells = 0
        self.notifications = []
        self.unread = ""
        self.tail = ""

    def write(self, text):
        self.bells += text.count("\x07")
        self.tail = (self.tail + text)[-2000:]
        self.unread += text
        self.notifications += re.findall(r"\x1b\]9;(.*?)\x1b\\", self.unread)
        # Keep a desktop notification that the next write will complete.
        started = self.unread.rfind("\x1b]9;")
        self.unread = self.unread[started:] if started > self.unread.rfind("\x1b\\") else self.unread[-3:]
        self.stream.feed(text)

    def title(self):
        return self.screen.title

    def flush(self):
        pass

    def text(self):
        # Wide graphemes occupy a lead cell and an empty continuation cell.
        return "\n".join(
            "".join(self.screen.buffer[row][column].data for column in range(self.screen.columns))
            for row in range(self.screen.lines)
        )


def wait_until(terminal, condition, description):
    deadline = time.monotonic() + 12
    while not condition():
        assert time.monotonic() < deadline, (description, terminal.logfile_read.text())
        try:
            terminal.read_nonblocking(size=8192, timeout=0.2)
        except pexpect.TIMEOUT:
            pass


def wait_for(terminal, text, *, present=True):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if (text in terminal.logfile_read.text()) == present:
            return
        try:
            terminal.read_nonblocking(size=8192, timeout=0.2)
        except pexpect.TIMEOUT:
            pass
        except pexpect.EOF as error:
            raise AssertionError(f"terminal exited waiting for {text!r}\n{terminal.logfile_read.text()}\n{terminal.logfile_read.tail!r}") from error
    expected = "present" if present else "absent"
    raise AssertionError(f"expected {text!r} to be {expected}\n{terminal.logfile_read.text()}")


def turn(terminal, text):
    terminal.send(text + "\r")


def tool_call(identifier, name, arguments):
    return {"tool_calls": [
        {"index": 0, "id": identifier, "function": {"name": name, "arguments": json.dumps(arguments)}}
    ]}
