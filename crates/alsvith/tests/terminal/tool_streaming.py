import http.server
import json
import os
import subprocess
import threading

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


class StreamedToolProvider(Fixture):
    requests = []
    release = threading.Event()
    chunk_size = 18

    def send_responses_reply(self, request):
        last = request["input"][-1]
        if last.get("type") == "function_call_output":
            output = [{"type": "message", "content": [{
                "type": "output_text", "text": "Approved replacement applied.",
            }]}]
            self.send("text/event-stream", self.frame(self.completed(output)))
            return

        complete = last.get("content") == "Prepare a reviewed edit."
        old, new = ("Draft report", "Published report") if complete else ("Published report", "Lost report")
        arguments = json.dumps({"path": "report.md", "old": old, "new": new})
        call = {
            "type": "function_call", "call_id": "complete-edit" if complete else "abandoned-edit",
            "name": "files_replace", "arguments": "",
        }
        first = self.frame({
            "type": "response.output_item.added", "output_index": 0, "item": call,
        }) + self.frame(self.delta(arguments[:self.chunk_size]))
        rest = self.frame(self.delta(arguments[self.chunk_size:]))
        if complete:
            rest += self.frame(self.completed([{**call, "arguments": arguments}]))

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(first) + len(rest)))
        self.end_headers()
        self.wfile.write(first)
        self.wfile.flush()
        if self.release.wait(timeout=8):
            self.wfile.write(rest)

    @staticmethod
    def frame(event):
        return f"data: {json.dumps(event)}\n\n".encode()

    @staticmethod
    def delta(text):
        return {"type": "response.function_call_arguments.delta", "output_index": 0, "delta": text}

    @staticmethod
    def completed(output):
        return {"type": "response.completed", "response": {"status": "completed", "output": output}}


def tool_call_streaming(root):
    folder = root / "streamed-tool-calls"
    folder.mkdir()
    config = folder / "config.lua"
    workspace = folder / "workspace"
    workspace.mkdir()
    report = workspace / "report.md"
    report.write_text("Draft report\n")
    args = ["--config", str(config), "--data-dir", str(folder / "data"),
            "--workspace", str(workspace), "--share-workspace"]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env.update(TERM="xterm-256color", ALSVITH_TEST_TOOL_KEY="fixture-tool-key")

    def cli(*command):
        return subprocess.check_output([BINARY, *args, *command], env=env, text=True, timeout=10)

    StreamedToolProvider.requests.clear()
    StreamedToolProvider.release.clear()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), StreamedToolProvider) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        settings = local_settings(server.server_port)
        settings["providers"]["local"].update(
            kind="openai_responses", credential="env:ALSVITH_TEST_TOOL_KEY",
        )
        write_config(config, settings)
        with pexpect.spawn(str(BINARY), args, encoding="utf-8", timeout=12,
                           dimensions=(32, 120), env=env) as terminal:
            terminal.logfile_read = Display(120, 32)
            wait_for(terminal, "Ask a question")
            turn(terminal, "Prepare a reviewed edit.")
            try:
                wait_for(terminal, f"Preparing Replace | {StreamedToolProvider.chunk_size} B")
                assert "Review pending" not in terminal.logfile_read.text()
                assert report.read_text() == "Draft report\n"
            finally:
                StreamedToolProvider.release.set()
            wait_for(terminal, "Review pending | files_replace")
            assert report.read_text() == "Draft report\n"
            terminal.sendcontrol("y")
            wait_for(terminal, "Approved replacement applied.")
            wait_for(terminal, "Ready")
            assert report.read_text() == "Published report\n"

            turn(terminal, "Discard the incomplete edit.")
            wait_for(terminal, "model stream ended without a supported complete response")
            assert report.read_text() == "Published report\n"
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0

        session = cli("sessions", "list").split()[0]
        events = [json.loads(line) for line in cli("sessions", "export", session, "--include-content").splitlines()]
        starts = [event for event in events if event["event"] == "tool_started"]
        assert [event["call_id"] for event in starts] == ["complete-edit"]
        assert all(event["event"] != "tool_call_progress" for event in events)
        assert StreamedToolProvider.requests[1]["input"][-1]["call_id"] == "complete-edit"
    print("Streamed proposals showed progress, and only the completed, reviewed edit executed")
