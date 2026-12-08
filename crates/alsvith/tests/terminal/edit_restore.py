import json
import os
from pathlib import Path

import pexpect

from .fixture import Fixture, local_settings, tool_call, turn, wait_for, write_config
from .patches import AFTER, BEFORE, REPORT, change, files, git_patch, session_of, snapshot
from .recovery import Journey, provider


APPLY = "Apply the workshop edits."
DONE = "The workshop edits are recorded."


def saved_edits(journey, session):
    return json.loads(journey.cli("sessions", "edits", session, "--json").stdout)


def preview(journey, session, edit):
    return json.loads(journey.cli("sessions", "restore", session, edit, "--json").stdout)


def approve(journey, plan, *, check=True):
    return journey.cli("sessions", "restore", plan["session"], plan["edit"], "--approve",
                       plan["confirmation"], "--json", check=check)


def confirm_patch(journey, prompt=APPLY):
    with journey.tty() as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, prompt)
        wait_for(terminal, "Review pending | files_patch")
        session = session_of(journey)
        assert not saved_edits(journey, session)
        terminal.sendcontrol("y")
        wait_for(terminal, DONE)
        wait_for(terminal, "Ready")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    return session


def restored_history(root):
    root.mkdir(parents=True, exist_ok=True)
    patch = git_patch(root)

    class EditProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["role"] == "tool":
                self.chat_choice({"content": DONE})
            else:
                assert last["content"] == APPLY
                self.chat_choice(tool_call("save-workshop", "files_patch", {"patch": patch}), "tool_calls")

    with provider(EditProvider) as server:
        journey = Journey(root, "restore-completed", server.server_port)
        journey.file.unlink()
        files(journey.workspace, BEFORE)
        try:
            session = confirm_patch(journey)
            snapshot(journey, AFTER)
        finally:
            server.shutdown()

    [entry] = saved_edits(journey, session)
    assert entry["state"] == "applied" and entry["workspace"] == str(journey.workspace)
    assert entry["paths"] == len(BEFORE.keys() | AFTER.keys())
    assert entry["bytes"] == sum(len(contents) for contents in BEFORE.values())
    edit = entry["id"]
    started, = [event for event in journey.events(session) if event["event"] == "tool_started"]
    assert started["id"] == edit

    with journey.tty("sessions", "restore", session, edit) as terminal:
        terminal.expect(r"Confirm this preview with --approve ([0-9a-f]{64})")
        confirm = terminal.match.group(1)
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    plan = preview(journey, session, edit)
    assert plan["confirmation"] == confirm and plan["changes"] == entry["paths"]
    assert "-Ready report\r\n+Draft report\r\n" in plan["diff"]
    assert "old mode 100744\nnew mode 100644" in plan["diff"]
    assert "+++ /dev/null" in plan["diff"]
    snapshot(journey, AFTER)

    # Replacing a file with the same bytes and permissions still invalidates the preview.
    other = journey.workspace / "different-inode"
    other.write_bytes(AFTER[REPORT])
    other.chmod(0o644)
    os.replace(other, journey.workspace / REPORT)
    refused = approve(journey, plan, check=False)
    assert refused.returncode != 0 and "restore preview changed" in refused.stderr, refused.stderr
    snapshot(journey, AFTER)

    (journey.workspace / REPORT).write_bytes(b"A later operator edit.\r\n")
    refused = journey.cli("sessions", "restore", session, edit, check=False)
    assert refused.returncode != 0 and "changed since the saved edit" in refused.stderr, refused.stderr
    snapshot(journey, AFTER | {REPORT: b"A later operator edit.\r\n"})
    (journey.workspace / REPORT).write_bytes(AFTER[REPORT])
    denied = journey.cli("--policy", "read-only", "sessions", "restore", session, edit, check=False)
    assert denied.returncode != 0 and "policy withholds workspace restore access" in denied.stderr
    assert not json.loads(journey.cli("sessions", "pending", session, "--json").stdout)

    plan = preview(journey, session, edit)
    result = json.loads(approve(journey, plan).stdout)
    assert result == {"id": edit, "changes": entry["paths"], "restored": True}
    snapshot(journey, BEFORE, {path: 0o644 for path in BEFORE})
    [entry] = saved_edits(journey, session)
    assert entry["state"] == "restored" and entry["restored_at"]
    acknowledgement, = [event for event in journey.events(session) if event["event"] == "effect_acknowledged"]
    assert acknowledgement["id"] == edit and acknowledgement["restored"]
    assert approve(journey, plan, check=False).returncode != 0
    assert not json.loads(journey.cli("sessions", "pending", session, "--json").stdout)
    assert len(EditProvider.requests) == 2
    print("A completed Git patch restored files and modes offline after a token-bound preview. Drift and read-only policy blocked it.")


def history_limits(root):
    class EditProvider(Fixture):
        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["role"] == "tool":
                self.chat_choice({"content": DONE})
            else:
                old, new = last["content"].split(" → ")
                path = "long.md" if old == "Long draft" else "note.md"
                self.chat_choice(tool_call("edit-heading", "files_patch", {"patch": change(path, old, new)}), "tool_calls")

    def configure(settings):
        settings["defaults"] = {"policy": "approve-for-me"}
        settings["workspace"] = {"edit_history": {"max_entries": 1, "max_bytes": 1024}}

    with provider(EditProvider) as server:
        journey = Journey(root, "edit-history-quota", server.server_port, configure)
        (journey.workspace / "note.md").write_text("First\n")
        try:
            journey.cli("run", "First → Second")
            session = session_of(journey)
            [first] = saved_edits(journey, session)
            journey.cli("run", "--resume", session, "Second → Third")
            [second] = saved_edits(journey, session)
            assert second["id"] != first["id"] and second["bytes"] == len("Second\n")

            long_note = journey.workspace / "long.md"
            details = "Long workshop reference.\n" * 100
            long_note.write_text("Long draft\n" + details)
            journey.cli("run", "--resume", session, "Long draft → Long ready")
            assert long_note.read_text() == "Long ready\n" + details
            assert saved_edits(journey, session) == [second]

            settings = local_settings(server.server_port, tool_mode="compatible")
            configure(settings)
            settings["workspace"]["edit_history"]["max_bytes"] = 1
            write_config(Path(journey.arguments[1]), settings)
            journey.cli("run", "--resume", session, "Third → Fourth")
            assert not saved_edits(journey, session)
            assert (journey.workspace / "note.md").read_text() == "Fourth\n"

            settings["workspace"]["edit_history"] = {"enabled": False}
            write_config(Path(journey.arguments[1]), settings)
            journey.cli("run", "--resume", session, "Fourth → Fifth")
            assert not saved_edits(journey, session)
            assert (journey.workspace / "note.md").read_text() == "Fifth\n"
        finally:
            server.shutdown()
    print("Saved edit retention honored entry and byte budgets. Disabling history still allowed the workspace edit.")
