import json
import subprocess
import threading
import uuid

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Fixture, tool_call, turn, wait_for
from .goals import stop_supervisor
from .layouts import resize
from .recovery import Journey, kill_owner, provider
from .workspace_paths import file_group


READ = "Read the workshop note."
EXCERPT = "Read the second line of the same note."
OTHER = "Read the other note."
REPEAT = "Read the workshop note twice in this request."
EDIT = "Update the workshop note."
DONE = "Workshop note checked."
F6 = "\x1b[17~"


class GrantProvider(Fixture):
    requests = []

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last["role"] == "tool":
            if last["tool_call_id"] == "first":
                self.chat_choice(tool_call("again", "files_read", {"path": "./fixture.md"}), "tool_calls")
            else:
                self.answer_after_tool(last)
            return
        prompt = last["content"]
        if prompt == EDIT:
            call = tool_call("update", "files_replace", {
                "path": "fixture.md", "old": "Before review.", "new": "Saved change.",
            })
        else:
            arguments = {"path": "fixture.md"}
            if prompt == OTHER:
                arguments["path"] = "other.md"
            if prompt == EXCERPT:
                arguments = {"path": "./fixture.md", "start_line": 2, "lines": 1}
            call = tool_call("first" if prompt == REPEAT else "note", "files_read", arguments)
        self.chat_choice(call, "tool_calls")

    def answer_after_tool(self, last):
        self.chat_choice({"content": DONE})


def configure(settings):
    settings["profiles"]["general"]["policy"] = "review"
    settings["profiles"]["alternate"] = {**settings["profiles"]["general"]}
    settings["policies"] = {
        "review": {
            "workspace_paths": [{"pattern": "*.md", "read": "ask"}],
            "remember_approvals": {"workspace_read": 120},
        },
        "withhold": {"workspace_read": "deny"},
    }


def grants(journey, session):
    return json.loads(journey.cli("review", "grants", session, "--json").stdout)


def pending_reviews(journey, session):
    result = journey.cli("review", "list", session, "--json", check=False)
    if result.returncode and f"session {session} does not exist" in result.stderr:
        return []
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def events(journey, session, kind):
    return [event for event in journey.events(session) if event["event"] == kind]


def reusable_terminal(root):
    def settings(config):
        configure(config)
        config["ui"] = {"keys": {"review": {
            "ctrl+r": "none",
            "f6": {"action": "review.remember", "args": {"ttl_seconds": 180, "grant_scope": "session"}},
        }}}

    with provider(GrantProvider) as server:
        journey = Journey(root, "reusable-approvals", server.server_port, settings)
        journey.file.write_text("Synthetic workshop header.\nSecond-line marker.\n")
        (journey.workspace / "other.md").write_text("Different workshop note.\n")
        try:
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, READ)
                wait_for(terminal, "Review pending | files_read")
                wait_for(terminal, "F6 remember")
                resize(terminal, 42, 12)
                wait_for(terminal, "F6 remember")
                terminal.send(F6)
                wait_for(terminal, "Save approval")
                wait_for(terminal, "120 seconds in this conversation")
                wait_for(terminal, "Read any excerpt of fixture.md")
                terminal.send("\x1b")
                wait_for(terminal, "Approve once")
                terminal.send(F6)
                wait_for(terminal, "Ctrl+Y save")
                terminal.sendcontrol("y")
                resize(terminal, 118, 29)
                wait_for(terminal, DONE)
                wait_for(terminal, "Ready")
                session = journey.cli("sessions", "list").stdout.split()[0]
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0

            saved, = grants(journey, session)
            assert saved["state"] == "active" and saved["scope"] == "session" and saved["uses"] == 0
            result = journey.cli("run", "--resume", session, "--json", EXCERPT)
            assert DONE in result.stdout
            reused, = events(journey, session, "approval_reused")
            assert reused["grant"] == saved["id"] and reused["tool"] == "files_read"
            assert len(events(journey, session, "approval_required")) == 1
            assert "Second-line marker." in events(journey, session, "tool_finished")[-1]["result"]["content"]
            assert grants(journey, session)[0]["uses"] == 1

            branch = journey.cli("sessions", "branch", session).stdout.strip()
            assert grants(journey, branch) == []
            for options, scope, prompt in [
                ([], branch, READ),
                ([], session, OTHER),
                (["--profile", "alternate"], session, READ),
            ]:
                blocked = journey.cli(*options, "run", "--resume", scope, "--json", prompt, check=False)
                assert blocked.returncode != 0 and "requires an interactive review" in blocked.stdout + blocked.stderr
            denied = journey.cli("--policy", "withhold", "run", "--resume", session, "--json", READ)
            assert '"status":"denied"' in denied.stdout
            assert grants(journey, session)[0]["uses"] == 1

            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, f"/resume {session}")
                wait_for(terminal, DONE)
                turn(terminal, "/grants")
                wait_for(terminal, "Saved approvals")
                wait_for(terminal, "Active · conversation")
                terminal.send("\r")
                wait_for(terminal, "seconds remaining")
                wait_for(terminal, "Reuses  1")
                wait_for(terminal, saved["id"])
                terminal.send("\x1b")
                wait_for(terminal, "Saved approval", present=False)
                turn(terminal, "/grants")
                wait_for(terminal, "Read any excerpt of fixture.md")
                terminal.sendcontrol("x")
                wait_for(terminal, "Revoked · conversation")
                terminal.send("\x1b")
                wait_for(terminal, "Saved approvals", present=False)
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
            assert grants(journey, session)[0]["state"] == "revoked"
            stale = journey.cli("--policy", "review", "run", "--resume", session, "--json", READ, check=False)
            assert stale.returncode != 0 and "requires an interactive review" in stale.stdout + stale.stderr
            assert len(events(journey, session, "approval_reused")) == 1
        finally:
            server.shutdown()
    print("Terminal displayed capped approval scope, reused the same path, withheld other targets and peers, and revoked it")


def reusable_request(root):
    pause = threading.Event()
    release = threading.Event()

    class RecoveryProvider(GrantProvider):
        def answer_after_tool(self, last):
            if last["tool_call_id"] == "again" and not pause.is_set():
                pause.set()
                release.wait(timeout=15)
                return
            super().answer_after_tool(last)

    with provider(RecoveryProvider) as server:
        journey = Journey(root, "request-grant", server.server_port, configure)
        request = str(uuid.uuid4())
        try:
            with journey.tty("run", "--request-id", request, "--wait-for-review", "--json", REPEAT) as owner:
                pending, = wait_for_value(lambda: pending_reviews(journey, request))
                review = pending["review"]
                assert review["remember"]["max_seconds"] == 120
                excessive = journey.cli("review", "approve", review["id"], "--remember", "121", check=False)
                assert excessive.returncode != 0 and "1 to 120 seconds" in excessive.stderr
                assert grants(journey, request) == []
                journey.cli("review", "approve", review["id"], "--remember", "120", "--request-only")
                assert pause.wait(timeout=8)
                reused, = events(journey, request, "approval_reused")
                assert reused["grant"] == review["id"] and reused["call_id"] == "again"
                kill_owner(owner)

            assert journey.receipt(request)["status"] == "interrupted"
            saved, = grants(journey, request)
            assert saved["scope"] == "request" and saved["state"] == "active" and saved["uses"] == 1
            journey.cli("queue", "recover", request, "--json")
            assert journey.receipt(request)["status"] == "completed"
            assert [event["result"]["call_id"] for event in events(journey, request, "tool_finished")] == ["first", "again"]
            saved, = grants(journey, request)
            assert saved["state"] == "request_settled" and saved["uses"] == 1
            next_turn = journey.cli("run", "--resume", request, "--json", READ, check=False)
            assert next_turn.returncode != 0 and "requires an interactive review" in next_turn.stdout + next_turn.stderr
        finally:
            release.set()
            server.shutdown()
    print("A request-only grant reauthorized the next read, survived crash recovery, and ended when the request settled")


def reusable_edits_socket(root):
    def settings(config):
        config["profiles"]["general"]["policy"] = "edit"
        config["policies"] = {"edit": {"workspace_edit": "ask"}}

    with provider(GrantProvider) as server:
        journey = Journey(root, "socket-grant", server.server_port, settings)
        session = str(uuid.uuid4())
        socket = journey.workspace.parent / "data" / "control.sock"

        def control(*args):
            return subprocess.check_output([BINARY, "--socket", str(socket), *args],
                                           env=journey.env, text=True, timeout=10)

        def review_id():
            review, = wait_for_value(lambda: pending_reviews(journey, session))
            return review["review"]["id"]

        try:
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                control("run", "--background", "--request-id", session, "--json", EDIT)
                id = review_id()
                assert "Apply this exact content change" in control("review", "show", id)
                control("review", "approve", id, "--remember", "120")
                wait_for_value(lambda: journey.receipt(session)["status"] == "completed")
                assert journey.file.read_text() == "Saved change.\n"

                journey.file.write_text("Before review.\n")
                result = journey.cli("run", "--resume", session, "--json", EDIT)
                assert journey.file.read_text() == "Saved change.\n", result.stdout + result.stderr
                reused, = events(journey, session, "approval_reused")
                assert reused["grant"] == id and reused["tool"] == "files_replace"

                journey.file.write_text("Before review.\nKeep the rest of this file.\n")
                changed = journey.cli("run", "--resume", session, "--json", EDIT, check=False)
                assert changed.returncode != 0 and "requires an interactive review" in changed.stdout + changed.stderr
                assert journey.file.read_text() == "Before review.\nKeep the rest of this file.\n"
                revoked = json.loads(control("review", "revoke", id, "--json"))
                assert revoked["state"] == "revoked" and revoked["uses"] == 1

                journey.file.write_text("Before review.\n")
                request = json.loads(control("run", "--background", "--resume", session, "--json", EDIT))["request_id"]
                expiring = review_id()
                control("review", "approve", expiring, "--remember", "2")
                wait_for_value(lambda: journey.receipt(request)["status"] == "completed")
                wait_for_value(lambda: json.loads(control("review", "grants", session, "--json"))[0]["state"] == "expired")
                journey.file.write_text("Before review.\n")
                expired = journey.cli("run", "--resume", session, "--json", EDIT, check=False)
                assert expired.returncode != 0 and "requires an interactive review" in expired.stdout + expired.stderr
                assert journey.file.read_text() == "Before review.\n"
                stop_supervisor(worker)
        finally:
            server.shutdown()
    print("Private socket grants recorded and revoked exact edits, required review for different baselines, and expired")


def reusable_scans(root):
    scan = "List the workshop notes, search for the agenda, and inspect Git."
    repeat = "Inspect the same list, search, and Git scope again."
    different_query = "Search the workshop notes for a private draft."
    different_root = "List the whole workshop workspace."

    class ScanProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["role"] == "tool":
                self.chat_choice({"content": DONE})
                return
            if last["content"] == different_query:
                calls = tool_call("new-query", "files_search", {"directory": "notes", "query": "draft"})
            elif last["content"] == different_root:
                calls = tool_call("new-root", "files_list", {})
            else:
                directory = "./notes" if last["content"] == repeat else "notes"
                calls = file_group(
                    ("list", "files_list", {"directory": directory}),
                    ("search", "files_search", {"directory": directory, "query": "agenda"}),
                    ("git", "git_inspect", {}),
                )
            self.chat_choice(calls, "tool_calls")

    def settings(config):
        config["profiles"]["general"]["policy"] = "scan"
        config["policies"] = {
            "scan": {
                "workspace_read": "ask",
                "workspace_paths": [{"pattern": "notes/private.md", "read": "deny"}],
            },
            "one-time": {"workspace_read": "ask", "remember_approvals": {"workspace_read": 0}},
        }

    with provider(ScanProvider) as server:
        journey = Journey(root, "scan-grants", server.server_port, settings)
        notes = journey.workspace / "notes"
        notes.mkdir()
        (notes / "agenda.md").write_text("Workshop agenda is ready.\n")
        (notes / "private.md").write_text("Private workshop agenda draft.\n")
        subprocess.run(["git", "-c", "init.templateDir=", "init", "-q", "-b", "workshop", str(journey.workspace)],
                       check=True, env=journey.env, capture_output=True, timeout=5)
        session = str(uuid.uuid4())
        try:
            with journey.tty("run", "--request-id", session, "--wait-for-review", "--json", scan) as owner:
                for tool in ("files_list", "files_search", "git_inspect"):
                    pending, = wait_for_value(lambda: [
                        entry for entry in pending_reviews(journey, session) if entry["approved"] is None
                    ])
                    assert pending["review"]["tool"] == tool and pending["review"]["remember"]
                    journey.cli("review", "approve", pending["review"]["id"], "--remember", "120")
                owner.expect(pexpect.EOF)
            assert owner.exitstatus == 0
            journey.cli("run", "--resume", session, "--json", repeat)
            reused = events(journey, session, "approval_reused")
            assert [event["tool"] for event in reused] == ["files_list", "files_search", "git_inspect"]
            assert all(grant["uses"] == 1 for grant in grants(journey, session))
            results = [event["result"] for event in events(journey, session, "tool_finished")[-3:]]
            assert all(result["status"] == "completed" for result in results), results
            assert all("agenda.md" in result["content"] and "private.md" not in result["content"]
                       for result in results[:2]), results
            assert "refs/heads/workshop" in results[2]["content"]

            for prompt in (different_query, different_root):
                blocked = journey.cli("run", "--resume", session, "--json", prompt, check=False)
                assert blocked.returncode != 0 and "requires an interactive review" in blocked.stdout + blocked.stderr
            with journey.tty("--policy", "one-time", "run", "--resume", session, "--wait-for-review", "--json", different_root) as owner:
                pending, = wait_for_value(lambda: pending_reviews(journey, session))
                assert "remember" not in pending["review"]
                id = pending["review"]["id"]
                denied = journey.cli("review", "approve", id, "--remember", "120", check=False)
                assert denied.returncode != 0 and "can only be approved once" in denied.stderr
                journey.cli("review", "approve", id)
                owner.expect(pexpect.EOF)
            assert owner.exitstatus == 0
            assert len(grants(journey, session)) == len(reused)
        finally:
            server.shutdown()
    print("Directory, exact search and Git grants reused their own scopes. New queries and a zero cap kept one-time review.")
