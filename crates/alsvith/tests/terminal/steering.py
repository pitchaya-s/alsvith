import http.server
import json
import os
import subprocess
import threading

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, tool_call, turn, wait_for, write_config


EDIT = "Publish the draft report."
KEEP = "Keep the draft unchanged and report its status."
PLAIN = "Write a draft invitation."
CORRECTION = "Use a single sentence for the invite."
LATE = "Remember the invite is for Friday."


class SteeringProvider(Fixture):
    requests = []
    release = threading.Event()

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.requests.append(request)
        prompt = request["messages"][-1]["content"]
        if prompt in (EDIT, PLAIN) and not self.release.wait(timeout=8):
            self.send_error(504)
            return
        if prompt == EDIT:
            delta = tool_call("stale-edit", "files_replace", {
                "path": "report.md", "old": "Draft", "new": "Published",
            })
            finish = "tool_calls"
        else:
            delta = {"content": {
                KEEP: "The draft remains unchanged.",
                PLAIN: "Initial invitation draft.",
                CORRECTION: "Please join us on Friday.",
                LATE: "Friday is recorded.",
            }[prompt]}
            finish = "stop"
        frames = [
            {"choices": [{"delta": delta, "finish_reason": None}]},
            {"choices": [{"delta": {}, "finish_reason": finish}]},
        ]
        data = "".join(f"data: {json.dumps(frame)}\n\n" for frame in frames)
        self.send("text/event-stream", (data + "data: [DONE]\n\n").encode())


def steer_running_turn(root):
    folder = root / "steering"
    folder.mkdir()
    config = folder / "config.lua"
    workspace = folder / "workspace"
    workspace.mkdir()
    report = workspace / "report.md"
    report.write_text("Draft\n")
    args = ["--config", str(config), "--data-dir", str(folder / "data"), "--workspace", str(workspace)]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*command):
        return subprocess.check_output([BINARY, *args, *command], env=env, text=True, timeout=10)

    def journal(session):
        return [json.loads(line) for line in cli("sessions", "export", session, "--include-content").splitlines()]

    SteeringProvider.requests.clear()
    SteeringProvider.release.clear()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), SteeringProvider) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        write_config(config, local_settings(server.server_port, tool_mode="compatible"))
        with pexpect.spawn(str(BINARY), args, encoding="utf-8", timeout=12,
                           dimensions=(32, 120), env=env) as terminal:
            terminal.logfile_read = Display(120, 32)
            wait_for(terminal, "Ask a question")
            turn(terminal, EDIT)
            wait_for(terminal, "Waiting for model")
            try:
                turn(terminal, f"/steer {KEEP}")
                wait_for(terminal, "Steering queued")
            finally:
                SteeringProvider.release.set()
            wait_for(terminal, "The draft remains unchanged.")
            wait_for(terminal, "Ready")
            assert report.read_text() == "Draft\n"
            session = cli("sessions", "list").split()[0]
            observed = journal(session)
            assert all(event["event"] != "tool_started" for event in observed)
            skipped, = (event for event in observed if event["event"] == "tool_finished")
            assert skipped["result"]["call_id"] == "stale-edit"
            assert skipped["result"]["status"] == "denied"

            SteeringProvider.release.clear()
            turn(terminal, PLAIN)
            wait_for(terminal, "Waiting for model")
            run = journal(session)[-1]["run_id"]
            try:
                queued = json.loads(cli("run", "--resume", session, "--steer", run,
                                        "--enqueue", "--json", CORRECTION))
                assert queued["status"] == "queued"
            finally:
                SteeringProvider.release.set()
            wait_for(terminal, "Please join us on Friday.")
            wait_for(terminal, "Ready")
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0

        receipt = json.loads(cli("queue", "show", queued["request_id"], "--json"))
        assert receipt["status"] == "completed"
        events = journal(session)
        corrections = [event for event in events if event["event"] == "user_steering"]
        assert [event["text"] for event in corrections] == [KEEP, CORRECTION]
        assert corrections[1]["run_id"] == run
        assert receipt["last_sequence"] == corrections[1]["sequence"]
        assert len([event for event in events if event["event"] == "run_started"]) == 2
        branch = cli("sessions", "branch", session).strip()
        assert [event["text"] for event in journal(branch) if event["event"] == "user_steering"] == [
            KEEP, CORRECTION,
        ]

        late = json.loads(cli("run", "--resume", session, "--steer", run, "--enqueue", "--json", LATE))
        assert late["status"] == "queued"
        assert "Friday is recorded." in cli("queue", "run", session)
        first, redirected, draft, corrected, followup = SteeringProvider.requests
        assert first["messages"][-1]["content"] == EDIT
        assert redirected["messages"][-1]["content"] == KEEP
        assert redirected["messages"][-2]["tool_call_id"] == "stale-edit"
        assert draft["messages"][-1]["content"] == PLAIN
        assert corrected["messages"][-2]["content"] == "Initial invitation draft."
        assert corrected["messages"][-1]["content"] == CORRECTION
        assert followup["messages"][-1]["content"] == LATE
    print("Steering skipped a stale edit, redirected a text reply, and left a late correction queued")
