from contextlib import contextmanager
import fcntl
import http.server
import json
import os
import signal
import subprocess
import threading
import time
import uuid

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Display, Fixture, local_settings, tool_call, turn, wait_for, write_config


class Journey:
    def __init__(self, root, name, port, configure=lambda settings: None):
        folder = root / name
        self.workspace = folder / "workspace"
        self.workspace.mkdir(parents=True)
        self.file = self.workspace / "fixture.md"
        self.file.write_text("Before review.\n")
        settings = local_settings(port, tool_mode="compatible")
        configure(settings)
        config = folder / "config.lua"
        write_config(config, settings)
        self.arguments = [
            "--config", str(config), "--data-dir", str(folder / "data"),
            "--workspace", str(self.workspace),
        ]
        self.env = dict(os.environ, TERM="xterm-256color")

    def cli(self, *args, check=True):
        return subprocess.run(
            [BINARY, *self.arguments, *args], env=self.env, text=True,
            check=check, capture_output=True, timeout=10,
        )

    def tty(self, *args, size=(118, 29)):
        width, height = size
        terminal = pexpect.spawn(
            str(BINARY), [*self.arguments, *args], env=self.env,
            encoding="utf-8", timeout=12, dimensions=(height, width),
        )
        terminal.logfile_read = Display(width, height)
        return terminal

    @contextmanager
    def attended(self, ready, size=(118, 29), arguments=()):
        """Open the terminal, wait for `ready`, and expect a clean exit after the scenario."""
        self.cli("config", "check")
        with self.tty(*arguments, size=size) as terminal:
            wait_for(terminal, ready)
            yield terminal
            # Allow the reliable settled event to follow any provisional stream.
            time.sleep(0.2)
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)
        assert terminal.exitstatus == 0, (terminal.exitstatus, terminal.signalstatus)

    def receipt(self, request):
        return json.loads(self.cli("queue", "show", request, "--json").stdout)

    def reviews(self, session):
        return json.loads(self.cli("review", "list", session, "--json").stdout)

    def events(self, session):
        output = self.cli("sessions", "export", session, "--include-content").stdout
        return list(map(json.loads, output.splitlines()))


def provider(handler):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def kill_owner(owner):
    owner.kill(signal.SIGKILL)
    owner.expect(pexpect.EOF)
    owner.close()
    assert owner.signalstatus == signal.SIGKILL


def committed_edit_recovery(root):
    hold_requests = [threading.Event(), threading.Event()]
    release_requests = threading.Event()

    class EditProvider(Fixture):
        requests = []
        edit_followups = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last.get("tool_call_id") == "fixture_edit":
                self.edit_followups.append(request)
                index = len(self.edit_followups) - 1
                if index < len(hold_requests):
                    hold_requests[index].set()
                    release_requests.wait(timeout=20)
                    return
            super().send_chat_reply(request)

    with provider(EditProvider) as server:
        journey = Journey(root, "recover-committed-edit", server.server_port)
        try:
            with journey.tty() as owner:
                wait_for(owner, "Ask a question")
                turn(owner, "Review the fixture edit.")
                wait_for(owner, "Review pending | files_replace")
                owner.sendcontrol("y")
                assert hold_requests[0].wait(timeout=8)
                session = journey.cli("sessions", "list").stdout.split()[0]
                request, = json.loads(journey.cli("queue", "list", session, "--json").stdout)
                request = request["request_id"]
                assert journey.file.read_text() == "Changed under review.\n"
                settled, = [event for event in journey.events(session) if event["event"] == "tool_finished"]
                assert settled["result"]["status"] == "completed"
                kill_owner(owner)

            assert journey.receipt(request)["status"] == "interrupted"
            changed = journey.cli("--policy", "read-only", "queue", "recover", request, check=False)
            assert changed.returncode != 0
            assert "execution settings changed" in changed.stderr, changed.stderr
            assert journey.receipt(request)["status"] == "interrupted"
            assert len(EditProvider.edit_followups) == 1

            with journey.tty("queue", "recover", request, "--json") as retry:
                assert hold_requests[1].wait(timeout=8), retry.logfile_read.text()
                duplicate = journey.cli("queue", "recover", request, "--json", check=False)
                assert duplicate.returncode != 0 and "already active" in duplicate.stderr
                assert len(EditProvider.edit_followups) == 2
                kill_owner(retry)

            assert journey.receipt(request)["status"] == "interrupted"
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, f"/resume {session}")
                wait_for(terminal, "Review the fixture edit.")
                turn(terminal, "/queue")
                wait_for(terminal, "Recover interrupted turn")
                terminal.send("\r")
                wait_for(terminal, "The tool returned a result.")
                wait_for(terminal, "Ready")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0

            events = journey.events(session)
            assert journey.receipt(request)["status"] == "completed"
            assert {event["run_id"] for event in events} == {request}
            assert sum(event["event"] == "user_message" for event in events) == 1
            assert sum(event["event"] == "tool_started" for event in events) == 1
            assert sum(event["event"] == "tool_finished" for event in events) == 1
            assert [event["next_step"] for event in events if event["event"] == "run_recovered"] == [3, 4]
            assert len(EditProvider.edit_followups) == 3
            assert EditProvider.edit_followups[0] == EditProvider.edit_followups[1] == EditProvider.edit_followups[2]
            assert journey.file.read_text() == "Changed under review.\n"
        finally:
            release_requests.set()
            server.shutdown()
    print("TUI recovered a twice-interrupted edit with one committed effect and the original model history")


def uncertain_effect_recovery(root):
    entered = threading.Event()
    release = threading.Event()

    class IntegrationProvider(Fixture):
        requests = []
        effects = []

        def mcp(self, request):
            if request["method"] == "tools/call":
                self.effects.append(request["params"])
                entered.set()
                release.wait(timeout=16)
                return
            super().mcp(request)

    with provider(IntegrationProvider) as server:
        def integration(settings):
            settings["mcp"] = {
                "fixture": {"url": f"http://127.0.0.1:{server.server_port}/mcp"},
            }
        journey = Journey(root, "recover-uncertain-effect", server.server_port, integration)
        request = str(uuid.uuid4())
        try:
            with journey.tty(
                "run", "--request-id", request, "--wait-for-review", "--json", "Review the fixture lookup.",
            ) as owner:
                owner.expect_exact("Waiting for review")
                review, = wait_for_value(lambda: journey.reviews(request))
                journey.cli("review", "approve", review["review"]["id"])
                assert entered.wait(timeout=8)
                kill_owner(owner)

            assert journey.receipt(request)["status"] == "interrupted"
            effect, = json.loads(journey.cli("sessions", "pending", request, "--json").stdout)
            blocked = journey.cli("queue", "recover", request, "--json", check=False)
            assert blocked.returncode != 0 and effect["id"] in blocked.stderr, blocked.stderr
            assert len(IntegrationProvider.requests) == 1
            assert journey.receipt(request)["status"] == "interrupted"
            release.set()
            journey.cli("sessions", "acknowledge", request, effect["id"])
            journey.cli("queue", "recover", request, "--json")

            assert len(IntegrationProvider.effects) == 1
            assert "acknowledged its uncertain outcome" in IntegrationProvider.requests[-1]["messages"][-1]["content"]
            events = journey.events(request)
            receipt, = [event for event in events if event["event"] == "tool_finished"]
            assert receipt["id"] == effect["id"] and receipt["result"]["status"] == "failed"
            assert journey.receipt(request)["status"] == "completed"
        finally:
            release.set()
            server.shutdown()
    print("Recovery required acknowledgement of an uncertain integration and never repeated its dispatch")


def paused_supervisor_recovery(root):
    for stop_at in ("pause", "review"):
        interrupted_supervisor(root, stop_at)


def interrupted_supervisor(root, stop_at):
    entered = threading.Event()
    propose = threading.Event()

    class PausedProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["content"] == "Review the fixture edit.":
                entered.set()
                assert propose.wait(timeout=10)
            if last.get("tool_call_id") == "fixture_edit":
                assert "proposal was skipped" in last["content"]
                self.chat_choice(tool_call("review_again", "files_replace", {
                    "path": "fixture.md", "old": "Before review.", "new": "Changed under review.",
                }), "tool_calls")
                return
            super().send_chat_reply(request)

    with provider(PausedProvider) as server:
        journey = Journey(root, f"recover-supervisor-{stop_at}", server.server_port)
        old_review = None
        try:
            queued = json.loads(journey.cli("run", "--background", "--json", "Review the fixture edit.").stdout)
            request, session = queued["request_id"], queued["session_id"]
            with journey.tty("queue", "serve") as owner:
                wait_for(owner, "Queue supervisor ready")
                assert entered.wait(timeout=8)
                if stop_at == "pause":
                    journey.cli("queue", "pause", request)
                propose.set()
                if stop_at == "pause":
                    wait_for_value(lambda: any(event["event"] == "run_paused" for event in journey.events(session)))
                else:
                    waiting, = wait_for_value(lambda: journey.reviews(session))
                    old_review = waiting["review"]["id"]
                kill_owner(owner)

            if old_review:
                # A recovery owner has acquired the session lease and has yet to repair the receipt.
                lock = journey.workspace.parent / "data" / "locks" / session
                with lock.open("r+b") as replacement:
                    fcntl.flock(replacement, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    assert not journey.reviews(session)
                    stale = journey.cli("review", "approve", old_review, check=False)
                    assert stale.returncode != 0 and "has exited" in stale.stderr

            assert journey.receipt(request)["status"] == "interrupted"
            with journey.tty("queue", "serve") as restarted:
                wait_for(restarted, "Queue supervisor ready")
                time.sleep(0.4)
                assert len(PausedProvider.requests) == 1
                assert journey.file.read_text() == "Before review.\n"
                restarted.sendcontrol("c")
                restarted.expect(pexpect.EOF)
            assert restarted.exitstatus == 0
            assert not journey.reviews(session)

            with journey.tty("queue", "recover", request, "--wait-for-review", "--json") as recovery:
                review, = wait_for_value(lambda: journey.reviews(session))
                assert review["request_id"] == request
                if old_review:
                    assert old_review != review["review"]["id"]
                    assert journey.cli("review", "approve", old_review, check=False).returncode != 0
                assert journey.file.read_text() == "Before review.\n"
                journey.cli("review", "approve", review["review"]["id"])
                recovery.expect(pexpect.EOF)
            assert recovery.exitstatus == 0
            assert journey.receipt(request)["status"] == "completed"
            assert journey.file.read_text() == "Changed under review.\n"
            events = journey.events(session)
            skipped, completed = [event["result"] for event in events if event["event"] == "tool_finished"]
            assert (skipped["call_id"], skipped["status"]) == ("fixture_edit", "denied")
            assert (completed["call_id"], completed["status"]) == ("review_again", "completed")
            if old_review:
                stale, = [event for event in events
                          if event["event"] == "approval_resolved" and event["id"] == old_review]
                assert stale["approved"] is False
        finally:
            propose.set()
            server.shutdown()
    print(f"A restarted supervisor left its {stop_at} request idle. Explicit recovery reviewed a new edit proposal")


def workflow_recovery(root):
    entered = threading.Event()
    release = threading.Event()

    class WorkflowProvider(Fixture):
        requests = []
        followups = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["content"] == "Verify the committed edit.":
                self.followups.append(request)
                if len(self.followups) == 1:
                    entered.set()
                    release.wait(timeout=16)
                    return
                self.chat_choice({"content": "Verified the earlier change."})
                return
            super().send_chat_reply(request)

    def workflow(settings):
        settings["commands"] = {"handoff": {"kind": "workflow", "workflow": "handoff"}}
        settings["workflows"] = {"handoff": {"steps": [
            {"prompt": "Review the fixture edit."},
            {"prompt": "Verify the committed edit."},
            {"prompt": "Write the handoff summary."},
        ]}}

    with provider(WorkflowProvider) as server:
        journey = Journey(root, "recover-workflow", server.server_port, workflow)
        request = str(uuid.uuid4())
        try:
            with journey.tty("invoke", "handoff", "--request-id", request, "--wait-for-review", "--json") as owner:
                owner.expect_exact("Waiting for review")
                review, = journey.reviews(request)
                journey.cli("review", "approve", review["review"]["id"])
                assert entered.wait(timeout=8)
                kill_owner(owner)

            assert journey.receipt(request)["status"] == "interrupted"
            journey.cli("queue", "recover", request, "--json")
            assert journey.receipt(request)["status"] == "completed"
            events = journey.events(request)
            assert [event["text"] for event in events if event["event"] == "user_message"] == [
                "Review the fixture edit.", "Verify the committed edit.", "Write the handoff summary.",
            ]
            stages = [event["run_id"] for event in events if event["event"] == "run_started"]
            assert stages[0] == request and len(set(stages)) == 3
            assert [event["run_id"] for event in events if event["event"] == "run_finished"] == stages
            assert [event["run_id"] for event in events if event["event"] == "run_recovered"] == stages[1:2]
            assert sum(event["event"] == "tool_started" for event in events) == 1
            assert WorkflowProvider.followups[0] == WorkflowProvider.followups[1]
            assert journey.file.read_text() == "Changed under review.\n"
        finally:
            release.set()
            server.shutdown()
    print("Workflow recovery resumed the interrupted stage and completed the remaining stage after a single edit")
