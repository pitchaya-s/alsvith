import http.server
import json
import os
import subprocess
import threading

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, tool_call, turn, wait_for, write_config


FIRST = "The work is finished."
SECOND = "Now the work is finished."


class CheckedProvider(Fixture):
    requests = []

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.requests.append(request)
        step = len(self.requests)
        if step in (1, 3):
            command = "echo draft > work.txt" if step == 1 else "touch ready.txt"
            delta = tool_call(f"command-{step}", "process_run", {"argv": ["sh", "-c", command]})
            finish = "tool_calls"
        else:
            delta = {"content": FIRST if step == 2 else SECOND}
            finish = "stop"
        frames = [
            {"choices": [{"delta": delta, "finish_reason": None}]},
            {"choices": [{"delta": {}, "finish_reason": finish}]},
        ]
        data = "".join(f"data: {json.dumps(frame)}\n\n" for frame in frames)
        self.send("text/event-stream", (data + "data: [DONE]\n\n").encode())


def finish_check_in_terminal(root):
    folder = root / "finish-checks"
    folder.mkdir()
    config = folder / "config.lua"
    workspace = folder / "workspace"
    workspace.mkdir()
    args = ["--config", str(config), "--data-dir", str(folder / "data"), "--workspace", str(workspace)]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*command):
        return subprocess.check_output([BINARY, *args, *command], env=env, text=True, timeout=10)

    CheckedProvider.requests.clear()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), CheckedProvider) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        settings = local_settings(server.server_port, tool_mode="compatible")
        settings["policies"] = {"build": {
            "process": "allow", "workspace_edit": "allow", "process_mode": "workspace",
        }}
        settings["profiles"]["general"]["policy"] = "build"
        settings["execution"] = {"checks": {"before_finish": [
            {"name": "ready", "argv": ["sh", "-c", "echo ready.txt is missing >&2; test -f ready.txt"]},
        ]}}
        write_config(config, settings)
        if "Contained process execution: available" not in cli("doctor"):
            print("Skipped the finish check terminal journey: this host cannot contain processes")
            return
        with pexpect.spawn(str(BINARY), args, encoding="utf-8", timeout=12,
                           dimensions=(40, 120), env=env) as terminal:
            terminal.logfile_read = Display(120, 40)
            wait_for(terminal, "Ask a question")
            turn(terminal, "Prepare the release files.")
            wait_for(terminal, SECOND)
            wait_for(terminal, "Ready")
            screen = terminal.logfile_read.text()
            # The first answer, the check's report and the corrected answer stay in order.
            report = screen.index("Finish check ready did not pass")
            assert screen.index(FIRST) < report < screen.index(SECOND), screen
            assert "ready.txt is missing" in screen, screen
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0
        assert (workspace / "ready.txt").exists()

        session = cli("sessions", "list").split()[0]
        events = [json.loads(line) for line in
                  cli("sessions", "export", session, "--include-content").splitlines()]
        correction, = (event for event in events if event["event"] == "user_steering")
        assert correction["check"] == "ready"
        assert events[-1]["event"] == "run_finished" and events[-1]["outcome"] == "completed"
        shown = cli("sessions", "show", session)
        assert "Finish check ready\nThe finish check \"ready\" did not pass" in shown, shown
        assert "Steering\n" not in shown, shown
        # The report is the newest message the model reads before it corrects the work.
        third = CheckedProvider.requests[2]["messages"]
        assert third[-2]["content"] == FIRST and "did not pass" in third[-1]["content"]
        assert len(CheckedProvider.requests) == 4
    print("A failed finish check appeared between the two answers and the corrected turn completed")
