import http.server
import json
import os
import subprocess
import threading

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def pause_running_turn(root):
    release = threading.Event()
    reject_next = threading.Event()

    class HeldProvider(Fixture):
        requests = []

        def do_POST(self):
            if not release.wait(timeout=8):
                self.send_error(504)
                return
            if reject_next.is_set():
                reject_next.clear()
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(503)
                self.send_header("Retry-After", "1")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            super().do_POST()

    folder = root / "pause"
    folder.mkdir()
    config = folder / "config.lua"
    workspace = folder / "workspace"
    workspace.mkdir()
    page = workspace / "fixture.md"
    page.write_text("Before review.\n")
    data = folder / "data"
    args = ["--config", str(config), "--data-dir", str(data), "--workspace", str(workspace)]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*command):
        return subprocess.check_output([BINARY, *args, *command], env=env, text=True, timeout=10)

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), HeldProvider) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        write_config(config, local_settings(server.server_port, tool_mode="compatible"))
        with pexpect.spawn(str(BINARY), args, encoding="utf-8", timeout=12,
                           dimensions=(32, 120), env=env) as terminal:
            terminal.logfile_read = Display(120, 32)
            wait_for(terminal, "Ask a question")
            for cancel in (False, True):
                release.clear()
                turn(terminal, "Review the fixture edit.")
                wait_for(terminal, "Waiting for model")
                try:
                    turn(terminal, "/pause")
                    wait_for(terminal, "Pause requested")
                    session = cli("sessions", "list").split()[0]
                    receipt, *_ = json.loads(cli("queue", "list", session, "--json"))
                    assert receipt["pause_requested"]
                    request = receipt["request_id"]
                finally:
                    release.set()
                wait_for(terminal, "Paused")
                assert "Review pending" not in terminal.logfile_read.text()
                if cancel:
                    cli("queue", "cancel", request)
                    wait_for(terminal, "Cancelled")
                else:
                    assert page.read_text() == "Before review.\n"
                    turn(terminal, "/continue")
                    wait_for(terminal, "Review pending | files_replace")
                    terminal.sendcontrol("y")
                    wait_for(terminal, "The tool returned a result.")
                    wait_for(terminal, "Ready")
                assert page.read_text() == "Changed under review.\n"
                settled = json.loads(cli("queue", "show", request, "--json"))
                assert settled["status"] == ("cancelled" if cancel else "completed")
                assert not settled.get("pause_requested", False)

            before = len(HeldProvider.requests)
            reject_next.set()
            turn(terminal, "Write a short note.")
            wait_for(terminal, "Retry 2 in 1.0s")
            turn(terminal, "/pause")
            wait_for(terminal, "Paused")
            assert len(HeldProvider.requests) == before
            turn(terminal, "/continue")
            wait_for(terminal, "Fixture response.")
            wait_for(terminal, "Ready")
            assert len(HeldProvider.requests) == before + 1
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0
        events = [
            json.loads(line) for line in cli("sessions", "export", session, "--include-content").splitlines()
        ]
        assert [event["event"] for event in events if event["event"] in ("run_paused", "run_resumed")] == [
            "run_paused", "run_resumed", "run_paused", "run_paused", "run_resumed",
        ]
        assert len([event for event in events if event["event"] == "tool_started"]) == 1
    print("Terminal pause held a proposed write and a provider retry, and supported cancellation while held")
