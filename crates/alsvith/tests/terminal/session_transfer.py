import copy
import json
import os
import sqlite3
import stat
import subprocess
from threading import Event

from .fixture import BINARY, Fixture, tool_call, turn, wait_for
from .layouts import resize
from .patches import session_of
from .recovery import Journey, provider
from .session_organization import listed, metadata, searched


TITLE = "Estuary field notebook"
PROMPT = "Check the estuary brief and update the note."
ANSWER = "I filed the estuary field note."
ATTACHED = "The west observation station is Lark Seven."
HOLD = "Hold the follow-up until the snapshot is saved."
FOLLOWUP = "The second field note is ready."
CONTINUE = "Continue in this workspace using the transferred history."
DESTINATION = "The destination note stayed unchanged."
BEFORE = "Needs review."
AFTER = "Observed in the estuary."
FILE = "Estuary research bundle.json"
EXPORT = "\x1b[17~"


def source_snapshot(root):
    observing = Event()
    release = Event()

    class Source(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last.get("tool_call_id") == "source-edit":
                self.chat_choice({"content": ANSWER})
            elif last["content"] == HOLD:
                observing.set()
                assert release.wait(15)
                self.chat_choice({"content": FOLLOWUP})
            else:
                assert last["content"].startswith(PROMPT) and ATTACHED in last["content"]
                self.chat_choice(tool_call("source-edit", "files_replace", {
                    "path": "fixture.md", "old": BEFORE, "new": AFTER,
                }), "tool_calls")

    def configure(settings):
        settings["ui"] = {"keys": {"global": {"f6": {
            "action": "session.export", "args": {"text": FILE},
        }}}}

    with provider(Source) as server:
        try:
            journey = Journey(root, "transfer-source", server.server_port, configure)
            journey.file.write_text(BEFORE + "\n")
            (journey.workspace / "station.md").write_text(ATTACHED + "\n")
            path = journey.workspace / FILE
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, "/attach station.md")
                wait_for(terminal, "station.md")
                turn(terminal, PROMPT)
                wait_for(terminal, "Review pending | files_replace")
                assert journey.file.read_text() == BEFORE + "\n"
                terminal.sendcontrol("y")
                wait_for(terminal, ANSWER)
                wait_for(terminal, "Ready")
                source = session_of(journey)
                turn(terminal, "/rename " + TITLE)
                wait_for(terminal, TITLE)
                journey.cli("sessions", "move", source, "Fieldwork/Estuary")
                journey.cli("sessions", "tag", source, "Observation", "Coast")
                turn(terminal, "/archive")
                wait_for(terminal, "Archived |")

                turn(terminal, HOLD)
                assert observing.wait(8)
                snapshot = journey.cli("sessions", "export", source, "--bundle").stdout
                document = json.loads(snapshot)
                assert len(document["turns"]) == 1 and HOLD not in snapshot
                release.set()
                wait_for(terminal, FOLLOWUP)
                wait_for(terminal, "Ready")

                terminal.send(EXPORT)
                wait_for(terminal, "Saved 2 settled turns")
                saved = path.read_bytes()
                terminal.send(EXPORT)
                wait_for(terminal, "Export failed")
                assert path.read_bytes() == saved
                assert stat.S_IMODE(path.stat().st_mode) == 0o600
            assert journey.file.read_text() == AFTER + "\n"
            assert len(Source.requests) == 3
            details = metadata(journey, source)
            bundle = json.loads(saved)
            assert bundle["organization"] == details and bundle["source_session"] == source
            assert bundle["turns"][0]["draft"] == {"prompt": PROMPT, "has_sources": True}
            first = bundle["turns"][0]["events"]
            assert ATTACHED in next(event["text"] for event in first if event["event"] == "user_message")
            assert [event["event"] for event in first if event["event"].startswith("approval_")] == [
                "approval_required", "approval_resolved",
            ]
            assert all("recovery" not in event and "recovery_hint" not in event for event in first)
            assert "remember" not in next(event["review"] for event in first if "review" in event)
            separate = journey.cli("sessions", "export", source, "--bundle", "--after", "0", check=False)
            assert separate.returncode == 2 and "cannot be used with" in separate.stderr
            collision = root / "existing-output.json"
            collision.write_text("Keep this file")
            failed = journey.cli("sessions", "export", source, "--bundle", "-o", str(collision), check=False)
            assert failed.returncode == 2 and collision.read_text() == "Keep this file"
            return path, bundle, source, details
        finally:
            release.set()
            server.shutdown()


def assert_rejected_imports(journey, bundle, path, known):
    def refuse(changed, needle):
        path.write_text(json.dumps(changed))
        refused = journey.cli("sessions", "import", str(path), check=False)
        assert refused.returncode == 2 and needle in refused.stderr, refused.stderr
        assert set(listed(journey, "--archive", "all")) == known

    changed = copy.deepcopy(bundle)
    changed["turns"][0]["events"] = [
        event for event in changed["turns"][0]["events"] if event["event"] != "tool_started"
    ]
    for event in changed["turns"][0]["events"]:
        if event["event"] == "tool_finished":
            event["id"] = None
    refuse(changed, "invalid event order")

    changed = copy.deepcopy(bundle)
    changed["turns"][0]["draft"]["prompt"] = "/archive"
    refuse(changed, "saved draft differs")
    changed = copy.deepcopy(bundle)
    changed["organization"]["folder"] = "../outside"
    refuse(changed, "enter a folder path")

    db_path = journey.workspace.parent / "data" / "sessions.sqlite3"
    with sqlite3.connect(db_path) as db:
        before = {table: db.execute(f"SELECT count(*) FROM {table}").fetchone()[0] for table in (
            "sessions", "events", "session_organization", "session_organization_search", "session_search",
            "session_presets", "branch_prompts", "turn_queue", "pending_effects", "session_imports",
        )}
        db.execute("""CREATE TRIGGER fixture_reject_import BEFORE INSERT ON events WHEN NEW.seq > 3
            BEGIN SELECT RAISE(ABORT, 'fixture refused later event'); END""")
    try:
        refuse(bundle, "fixture refused later event")
        with sqlite3.connect(db_path) as db:
            assert all(db.execute(f"SELECT count(*) FROM {table}").fetchone()[0] == count
                       for table, count in before.items())
    finally:
        with sqlite3.connect(db_path) as db:
            db.execute("DROP TRIGGER fixture_reject_import")

    fifo = path.with_suffix(".pipe")
    os.mkfifo(fifo)
    refused = journey.cli("sessions", "import", str(fifo), check=False)
    assert refused.returncode == 2 and "regular conversation bundle" in refused.stderr


def receive_snapshot(root, path, bundle, source, details):
    class Receiver(Fixture):
        requests = []
        mcp_methods = []

        def send_chat_reply(self, request):
            assert request["model"] == "estuary-reader"
            assert "files_replace" not in {item["function"]["name"] for item in request.get("tools", [])}
            messages = request["messages"]
            assert any(ATTACHED in (message.get("content") or "") for message in messages)
            assert any(message.get("tool_call_id") == "source-edit" for message in messages)
            assert any(message.get("content") == FOLLOWUP for message in messages)
            last = messages[-1]
            if last.get("tool_call_id") == "destination-edit":
                assert "is not available in this session" in last["content"]
                self.chat_choice({"content": DESTINATION})
            else:
                assert last["content"] == CONTINUE
                self.chat_choice(tool_call("destination-edit", "files_replace", {
                    "path": "fixture.md", "old": BEFORE, "new": AFTER,
                }), "tool_calls")

    def configure(settings):
        settings["providers"]["local"]["model"] = "estuary-reader"
        settings["profiles"]["general"]["policy"] = "read-only"
        port = settings["providers"]["local"]["base_url"].removesuffix("/v1")
        settings["mcp"] = {"fixture": {"url": port + "/mcp"}}

    with provider(Receiver) as server:
        try:
            journey = Journey(root, "transfer-destination", server.server_port, configure)
            journey.file.write_text(BEFORE + "\n")
            result = subprocess.run([BINARY, *journey.arguments, "sessions", "import", "-", "--json"],
                                    input=path.read_text(), env=journey.env, capture_output=True,
                                    text=True, timeout=10)
            assert result.returncode == 0, result.stderr
            receipt = json.loads(result.stdout)
            imported = receipt["session_id"]
            assert receipt == {"session_id": imported, "source_session": source, "turns": 2, "archived": True}
            assert imported != source and listed(journey) == {}
            imported_details = metadata(journey, imported)
            origin = imported_details.pop("imported")
            assert imported_details == details
            assert origin["source_session"] == source and origin["imported_at"]
            assert origin["through_sequence"] == len(journey.events(imported))
            preset = json.loads(journey.cli("sessions", "preset", imported, "--json").stdout)
            assert preset["target"]["model"] == "estuary-reader"
            assert preset["target"]["workspace"] == str(journey.workspace)
            assert Receiver.requests == [] and Receiver.mcp_methods == []
            assert json.loads(journey.cli("sessions", "pending", imported, "--json").stdout) == []
            assert json.loads(journey.cli("sessions", "edits", imported, "--json").stdout) == []
            assert json.loads(journey.cli("queue", "list", imported, "--json").stdout) == []
            assert json.loads(journey.cli("review", "list", imported, "--json").stdout) == []
            with sqlite3.connect(journey.workspace.parent / "data" / "sessions.sqlite3") as db:
                assert db.execute("SELECT count(*) FROM automation_events").fetchone()[0] == 0
            assert [(entry["session_id"], entry["sequence"]) for entry in searched(journey, "estuary field", "--archive", "archived", "--tag", "COAST")] == [(imported, 0)]
            assert searched(journey, "second field note", "--archive", "archived", "--messages")
            assert_rejected_imports(journey, bundle, root / "invalid bundle.json", {imported})
            assert Receiver.requests == [] and Receiver.mcp_methods == []

            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, f"/import {path}")
                wait_for(terminal, "Imported 2 turns")
                wait_for(terminal, TITLE)
                wait_for(terminal, "Read only | Archived | Imported history")
                resize(terminal, 46, 13)
                wait_for(terminal, FOLLOWUP)
                resize(terminal, 118, 29)
                second = set(listed(journey, "--archive", "archived")) - {imported}
                [second] = second
                assert second != source
                assert metadata(journey, second)["imported"]["source_session"] == source
                turn(terminal, "/fork Check the estuary brief")
                wait_for(terminal, "Fork from a turn")
                terminal.send("\r")
                wait_for(terminal, "Reattach sources")
                wait_for(terminal, PROMPT)
                wait_for(terminal, FOLLOWUP, present=False)
                wait_for(terminal, "Imported history", present=False)

            journey.cli("run", "--resume", imported, CONTINUE)
            assert journey.file.read_text() == BEFORE + "\n"
            assert len(Receiver.requests) == 2
            assert [event["result"]["status"] for event in journey.events(imported)
                    if event["event"] == "tool_finished"] == ["completed", "denied"]
            assert metadata(journey, imported)["imported"] == origin
            branch = journey.cli("sessions", "branch", imported, "--through", str(origin["through_sequence"])).stdout.strip()
            assert metadata(journey, branch)["imported"] == origin
        finally:
            server.shutdown()


def session_transfer(root):
    path, bundle, source, details = source_snapshot(root)
    receive_snapshot(root, path, bundle, source, details)
    print("A portable conversation preserved settled history, tool receipts, forkable prompts and archive metadata across workspaces. Import rollback and destination permissions held.")
