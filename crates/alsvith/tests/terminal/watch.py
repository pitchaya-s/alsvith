import http.server
import json
import os
import signal
import subprocess
import threading
import time

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


def event(observer):
    observer.expect(r"\r\n")
    return json.loads(observer.before)


def reattach_during_review(root, port):
    folder = root / "reattach"
    workspace = folder / "workspace"
    workspace.mkdir(parents=True)
    target = workspace / "fixture.md"
    target.write_text("Before review.\n")
    config = folder / "config.lua"
    write_config(config, local_settings(port, tool_mode="compatible"))
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"
    with pexpect.spawn(str(BINARY), [*arguments, "--workspace", str(workspace)], encoding="utf-8",
                       timeout=12, dimensions=(28, 98), env=env) as terminal:
        terminal.logfile_read = Display(98, 28)
        wait_for(terminal, "Ask a question")
        prompt = "Review the fixture edit."
        turn(terminal, prompt)
        wait_for(terminal, "Review pending | files_replace")
        result = subprocess.check_output(
            [BINARY, *arguments, "sessions", "search", "--all", "--json", prompt], env=env
        )
        session = json.loads(result)[0]["session_id"]
        command = [*arguments, "sessions", "watch", session]
        first = []
        with pexpect.spawn(str(BINARY), [*command, "--include-content"], encoding="utf-8",
                           timeout=10, env=env) as observer:
            while not first or first[-1]["event"] != "approval_required":
                first.append(event(observer))
            assert first[-1]["review"]["tool"] == "files_replace"
            assert "fixture.md" in first[-1]["review"]["plan"]["target"]
            observer.kill(signal.SIGINT)
            observer.expect(pexpect.EOF)
        assert observer.exitstatus == 130, (observer.exitstatus, observer.signalstatus)
        assert target.read_text() == "Before review.\n"

        cursor = first[-1]["sequence"]
        run = first[-1]["run_id"]
        review, = wait_for_value(lambda: json.loads(subprocess.check_output(
            [BINARY, *arguments, "review", "list", session, "--json"], env=env, timeout=8,
        )))
        assert review["sequence"] == cursor
        assert review["request_id"] == run
        assert review["review"] == first[-1]["review"]
        with pexpect.spawn(str(BINARY),
                           [*command, "--after", str(cursor), "--until-run", run],
                           encoding="utf-8", timeout=10, env=env) as observer:
            approved_at = time.monotonic()
            subprocess.check_call([BINARY, *arguments, "review", "approve", review["review"]["id"]],
                                  env=env, timeout=8, stdout=subprocess.DEVNULL)
            second = [event(observer)]
            first_live_ms = (time.monotonic() - approved_at) * 1000
            while second[-1]["event"] != "run_finished":
                second.append(event(observer))
            observer.expect(pexpect.EOF)
        assert observer.exitstatus == 0
        assert second[0]["event"] == "approval_resolved"
        assert all(set(item) == {"session_id", "run_id", "sequence", "event"}
                   for item in second)
        assert target.read_text() == "Changed under review.\n"
        wait_for(terminal, "Ready")
        wait_for(terminal, "Review pending", present=False)

        snapshot = subprocess.check_output(
            [BINARY, *arguments, "sessions", "export", session, "--after", str(cursor)], env=env
        )
        assert second == [json.loads(line) for line in snapshot.splitlines()]
        sequences = [item["sequence"] for item in first + second]
        assert sequences == list(range(1, len(sequences) + 1))

        target.write_text("Before review.\n")
        turn(terminal, "/new")
        wait_for(terminal, "Ask a question")
        turn(terminal, prompt)
        wait_for(terminal, "Review pending | files_replace")
        result = subprocess.check_output(
            [BINARY, *arguments, "sessions", "search", "--all", "--json", prompt], env=env
        )
        next_session, = [item["session_id"] for item in json.loads(result)
                         if item["session_id"] != session]
        cancel_review(terminal, arguments, env, next_session, target)

        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print(f"external approval closed the terminal review, observer reattached in {first_live_ms:.0f} ms")


def cancel_review(terminal, arguments, env, session, target):
    command = [BINARY, *arguments]
    snapshot = subprocess.check_output([*command, "sessions", "export", session], env=env)
    review = [json.loads(line) for line in snapshot.splitlines()][-1]
    assert review["event"] == "approval_required"
    request = review["run_id"]
    result = subprocess.check_output([*command, "queue", "cancel", request, "--json"], env=env)
    receipt = json.loads(result)
    assert receipt["status"] == "running" and receipt["cancel_requested"] is True
    wait_for(terminal, "Cancelled")
    assert target.read_text() == "Before review.\n"
    result = subprocess.run(
        [*command, "sessions", "watch", session, "--include-content", "--until-run", request],
        env=env, check=True, capture_output=True, timeout=8,
    )
    events = [json.loads(line) for line in result.stdout.splitlines()]
    assert events[-1]["outcome"] == "cancelled"
    assert all(event["event"] != "tool_started" for event in events)
    result = subprocess.check_output([*command, "queue", "show", request, "--json"], env=env)
    assert json.loads(result)["status"] == "cancelled"
    assert target.read_text() == "Before review.\n"
    print("external cancellation stopped an active review before the edit executed")


def cancel_dispatched_integration(root):
    entered = threading.Event()
    release = threading.Event()

    class SlowIntegration(Fixture):
        requests = []
        calls = []

        def mcp(self, request):
            if request["method"] == "tools/call":
                self.calls.append(request["params"])
                entered.set()
                release.wait(timeout=10)
                return
            super().mcp(request)

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), SlowIntegration) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            folder = root / "cancel-integration"
            folder.mkdir()
            config = folder / "config.lua"
            settings = local_settings(server.server_port, tool_mode="compatible")
            settings["mcp"] = {"fixture": {
                "url": f"http://127.0.0.1:{server.server_port}/mcp",
                "tools": {"default": "off", "include": ["lookup"]},
            }}
            write_config(config, settings)
            arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
            env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
            env["TERM"] = "xterm-256color"
            with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=10,
                               dimensions=(28, 98), env=env) as terminal:
                terminal.logfile_read = Display(98, 28)
                wait_for(terminal, "Ask a question")
                prompt = "Review the fixture lookup."
                turn(terminal, prompt)
                wait_for(terminal, "Review pending | mcp__fixture__lookup")
                terminal.sendcontrol("y")
                assert entered.wait(timeout=6)
                command = [BINARY, *arguments]
                hits = subprocess.check_output(
                    [*command, "sessions", "search", "--json", prompt], env=env
                )
                session = json.loads(hits)[0]["session_id"]
                snapshot = subprocess.check_output(
                    [*command, "sessions", "export", session, "--include-content"], env=env
                )
                started = [json.loads(line) for line in snapshot.splitlines()][-1]
                assert started["event"] == "tool_started"
                request = started["run_id"]
                signaled = subprocess.check_output(
                    [*command, "queue", "cancel", request, "--json"], env=env
                )
                assert json.loads(signaled)["cancel_requested"] is True
                settled = subprocess.run(
                    [*command, "sessions", "watch", session, "--include-content",
                     "--after", str(started["sequence"]), "--until-run", request],
                    env=env, check=True, capture_output=True, timeout=8,
                )
                events = [json.loads(line) for line in settled.stdout.splitlines()]
                assert events[-1]["outcome"] == "needs_reconciliation"
                assert any(event["event"] == "tool_finished"
                           and event["result"]["status"] == "uncertain" for event in events)
                pending = subprocess.check_output(
                    [*command, "sessions", "pending", session, "--json"], env=env
                )
                assert [item["id"] for item in json.loads(pending)] == [started["id"]]
                assert len(SlowIntegration.calls) == 1
                wait_for(terminal, "MCP call cancelled")
                wait_for(terminal, "Turn stopped")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
        finally:
            release.set()
            server.shutdown()
    print("external cancellation preserved an uncertain MCP effect for reconciliation")
