import http.server
import json
import os
import subprocess
import threading

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, tool_call, turn, wait_for, write_config


PLAN = "Plan an update to the report."
APPLY = "Apply the plan to the report."
PLAN_DONE = "Plan ready. Replace the draft status and verify the report."
WORK_DONE = "The report now shows its new status."


class PlanningProvider(Fixture):
    requests = []
    release = threading.Event()

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.requests.append(request)
        last = request["messages"][-1]
        if last.get("role") == "tool":
            answer = PLAN_DONE if last["tool_call_id"] == "plan-edit" else WORK_DONE
            delta, finish = {"content": answer}, "stop"
        else:
            planning = last.get("content") == PLAN
            if planning and not self.release.wait(timeout=8):
                self.send_error(504)
                return
            delta = tool_call("plan-edit" if planning else "work-edit", "files_replace", {
                "path": "report.md", "old": "Draft", "new": "Ready",
            })
            if planning:
                read = tool_call("plan-read", "files_read", {"path": "report.md"})["tool_calls"][0]
                delta["tool_calls"][0]["index"] = 1
                delta["tool_calls"].insert(0, read)
            finish = "tool_calls"
        frames = [
            {"choices": [{"delta": delta, "finish_reason": None}]},
            {"choices": [{"delta": {}, "finish_reason": finish}]},
        ]
        data = "".join(f"data: {json.dumps(frame)}\n\n" for frame in frames)
        self.send("text/event-stream", (data + "data: [DONE]\n\n").encode())


def planning_turn(root):
    folder = root / "planning"
    folder.mkdir()
    config = folder / "config.lua"
    workspace = folder / "workspace"
    workspace.mkdir()
    report = workspace / "report.md"
    report.write_text("Draft\n")
    args = ["--config", str(config), "--data-dir", str(folder / "data"),
            "--workspace", str(workspace), "--policy", "full-access"]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    def cli(*args_tail):
        return subprocess.check_output([BINARY, *args, *args_tail], env=env, text=True, timeout=10)

    PlanningProvider.requests.clear()
    PlanningProvider.release.clear()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), PlanningProvider) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        settings = local_settings(server.server_port, tool_mode="compatible")
        settings["execution"] = {"planning": {"instructions": "Start with acceptance checks."}}
        write_config(config, settings)
        with pexpect.spawn(str(BINARY), args, encoding="utf-8", timeout=12,
                           dimensions=(32, 120), env=env) as terminal:
            terminal.logfile_read = Display(120, 32)
            wait_for(terminal, "Ask a question")
            turn(terminal, f"/plan {PLAN}")
            try:
                wait_for(terminal, "Planning | Waiting for model")
            finally:
                PlanningProvider.release.set()
            wait_for(terminal, PLAN_DONE)
            wait_for(terminal, "Ready")
            assert report.read_text() == "Draft\n"
            turn(terminal, APPLY)
            wait_for(terminal, WORK_DONE)
            wait_for(terminal, "Ready")
            assert report.read_text() == "Ready\n"
            session = cli("sessions", "list").split()[0]
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0

        events = [json.loads(line) for line in cli("sessions", "export", session, "--include-content").splitlines()]
        beginnings = [event for event in events if event["event"] == "run_started"]
        assert [event.get("planning", False) for event in beginnings] == [True, False]
        started = [event["call_id"] for event in events if event["event"] == "tool_started"]
        assert started == ["plan-read", "work-edit"]
        results = [event["result"] for event in events if event["event"] == "tool_finished"]
        assert [(item["call_id"], item["status"]) for item in results] == [
            ("plan-read", "completed"), ("plan-edit", "denied"), ("work-edit", "completed"),
        ]
        first = PlanningProvider.requests[0]
        names = [tool["function"]["name"] for tool in first["tools"]]
        assert "files_read" in names and "files_replace" not in names and "process_run" not in names
        assert "Start with acceptance checks." in first["messages"][0]["content"]

        queued = json.loads(cli("run", "--plan", "--enqueue", "--json", PLAN))
        settings["execution"]["planning"].update(instructions="Updated planning prompt.", public_fetch=True)
        write_config(config, settings)
        assert PLAN_DONE in cli("queue", "run", queued["session_id"])
        saved = PlanningProvider.requests[-2]
        assert "Start with acceptance checks." in saved["messages"][0]["content"]
        names = [tool["function"]["name"] for tool in saved["tools"]]
        assert "web_fetch" not in names and "files_replace" not in names
    print("Planning kept writes out of a full-access session and preserved its settings through the queue")
