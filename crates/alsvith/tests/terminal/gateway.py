import json
import os
import signal
import socket
import stat
import subprocess

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Display, wait_for, write_config, local_settings


def control_socket(root, port):
    folder = root / "control"
    folder.mkdir()
    data = folder / "data"
    endpoint = data / "control.sock"
    config = folder / "config.lua"
    workspace = folder / "work"
    workspace.mkdir()
    document = workspace / "fixture.md"
    document.write_text("Before review.\n")
    write_config(config, local_settings(port, tool_mode="compatible"))
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env.update(TERM="xterm-256color", XDG_CONFIG_HOME=str(folder / "client-config"),
               XDG_DATA_HOME=str(folder / "client-data"))
    arguments = ["--config", str(config), "--data-dir", str(data), "--workspace", str(workspace),
                 "queue", "serve", "--listen"]

    def start():
        terminal = pexpect.spawn(str(BINARY), arguments, env=env, encoding="utf-8", timeout=12,
                                 dimensions=(24, 112))
        terminal.logfile_read = Display(112, 24)
        return terminal

    def client(*args):
        return subprocess.check_output(
            [BINARY, "--socket", str(endpoint), *args], env=env, text=True, timeout=10,
            stderr=subprocess.PIPE,
        )

    def embedded(*args):
        return subprocess.check_output(
            [BINARY, "--data-dir", str(data), *args], env=env, text=True, timeout=10,
            stderr=subprocess.PIPE,
        )

    def rpc(command, streaming=False):
        with socket.socket(socket.AF_UNIX) as peer:
            peer.settimeout(8)
            peer.connect(str(endpoint))
            peer.sendall((json.dumps(command) + "\n").encode())
            with peer.makefile("rb") as reader:
                while True:
                    response = json.loads(reader.readline())
                    yield response
                    if not streaming or response["type"] in ("end", "error"):
                        break

    def status(request):
        return json.loads(client("queue", "show", request, "--json"))

    data.mkdir(mode=0o700)
    endpoint.write_text("unrelated local file")
    conflict = subprocess.run([BINARY, *arguments], env=env, text=True,
                              capture_output=True, timeout=8)
    assert conflict.returncode == 2 and endpoint.read_text() == "unrelated local file"
    endpoint.unlink()
    with start() as host:
        wait_for(host, "Control socket")
        assert stat.S_IMODE(endpoint.stat().st_mode) == 0o600
        description, = rpc({"command": "describe"})
        assert description["type"] == "recipient"
        assert description["data"]["profile"] == "general"
        assert description["data"]["workspace"] == str(workspace)
        stale = dict(description["data"], instance="00000000-0000-0000-0000-000000000000")
        denied, = rpc({"command": "submit", "submission": {
            "request": "00000000-0000-0000-0000-000000000001",
            "recipient": stale,
            "prompt": "This prompt uses a stale recipient.",
        }})
        assert denied["type"] == "error" and "recipient changed" in denied["data"]["message"]
        admitted = json.loads(client("run", "--background", "--json", "Summarize the afternoon notes."))
        assert admitted["background"] and admitted["status"] == "queued"
        session, request = admitted["session_id"], admitted["request_id"]
        events = list(rpc({"command": "watch", "watch": {
            "session": session, "after": 0, "until_run": request,
        }}, streaming=True))
        assert events[-1]["type"] == "end"
        for index, frame in enumerate(events[:-1], start=1):
            assert frame["type"] == "event"
            assert set(frame["data"]) == {"session_id", "run_id", "sequence", "event"}
            assert frame["data"]["sequence"] == index
        observed = [json.loads(row) for row in client(
            "sessions", "watch", session, "--after", "1", "--include-content", "--until-run", request,
        ).splitlines()]
        assert observed[0]["sequence"] == 2
        assert observed[0]["text"] == "Summarize the afternoon notes."
        assert observed[-1]["outcome"] == "completed"
        native_events = embedded("sessions", "watch", session, "--after", "1",
                                 "--include-content", "--until-run", request)
        assert [json.loads(row) for row in native_events.splitlines()] == observed
        exported = embedded("sessions", "export", session, "--limit", "2")
        assert [json.loads(row) for row in exported.splitlines()] == [
            frame["data"] for frame in events[:2]
        ]
        assert client("sessions", "watch", session, "--after", str(observed[-1]["sequence"]),
                      "--until-run", request) == ""
        wait_for_value(lambda: status(request)["status"] == "completed")
        assert not (folder / "client-data").exists()
        assert not (folder / "client-config").exists()

        editing = json.loads(client("run", "--background", "--json", "Review the fixture edit."))
        wait_for(host, "Review files_replace")
        cancelled = json.loads(client("queue", "cancel", editing["request_id"], "--json"))
        assert cancelled["cancel_requested"]
        wait_for_value(lambda: status(editing["request_id"])["status"] == "cancelled")
        assert document.read_text() == "Before review.\n"

        editing = json.loads(client("run", "--background", "--json", "Review the fixture edit."))
        queued_review = wait_for_value(
            lambda: json.loads(client("review", "list", editing["session_id"], "--json"))
        )[0]
        assert json.loads(embedded("review", "list", editing["session_id"], "--json")) == [queued_review]
        review_id = queued_review["review"]["id"]
        plan = json.loads(client("review", "show", review_id, "--json"))["review"]["plan"]
        assert plan["target"] == "fixture.md" and "+Changed under review." in plan["preview"]
        assert document.read_text() == "Before review.\n"
        cursor = queued_review["sequence"]
        previous = rpc({"command": "watch", "watch": {
            "session": editing["session_id"], "after": cursor - 1,
        }}, streaming=True)
        assert next(previous)["data"]["event"] == "approval_required"
        previous.close()
        paused = json.loads(client("queue", "pause", editing["request_id"], "--json"))
        assert paused["status"] == "running" and paused["pause_requested"]
        with socket.socket(socket.AF_UNIX) as observer:
            observer.settimeout(8)
            observer.connect(str(endpoint))
            watch = {"command": "watch", "watch": {
                "session": editing["session_id"], "after": cursor,
                "include_content": True, "until_run": queued_review["run_id"],
            }}
            observer.sendall((json.dumps(watch) + "\n").encode())
            client("review", "approve", review_id)
            with observer.makefile("rb") as stream:
                held = [json.loads(stream.readline())["data"], json.loads(stream.readline())["data"]]
        assert [event["event"] for event in held] == ["approval_resolved", "run_paused"]
        assert held[0]["sequence"] == cursor + 1
        assert document.read_text() == "Before review.\n"
        assert status(editing["request_id"])["pause_requested"]
        resumed_receipt = json.loads(client("queue", "resume", editing["request_id"], "--json"))
        assert not resumed_receipt.get("pause_requested", False)
        resumed = [json.loads(line) for line in client(
            "sessions", "watch", editing["session_id"], "--after", str(held[-1]["sequence"]),
            "--include-content", "--until-run", queued_review["run_id"],
        ).splitlines()]
        assert resumed[0]["event"] == "run_resumed"
        assert resumed[-1]["outcome"] == "completed"
        wait_for_value(lambda: status(editing["request_id"])["status"] == "completed")
        assert document.read_text() == "Changed under review.\n"

        os.kill(host.pid, signal.SIGKILL)
        host.expect(pexpect.EOF)
    assert host.signalstatus == signal.SIGKILL
    assert endpoint.is_socket()
    with start() as restarted:
        wait_for(restarted, "Control socket")
        assert status(request)["status"] == "completed"
        restarted.sendcontrol("c")
        restarted.expect(pexpect.EOF)
    assert restarted.exitstatus == 0 and not endpoint.exists()
    print("socket clients paused a reviewed edit, disconnected, and resumed from the held event")
