"""Fault-inject Linux renames while exercising the real workspace broker with strace."""

import json
import sqlite3
import subprocess
from uuid import uuid4

import pexpect

from .background import wait_for_value
from .edit_restore import APPLY, DONE, approve, confirm_patch, preview, saved_edits
from .fixture import BINARY, Display, Fixture, tool_call, turn, wait_for
from .patches import change, files, session_of, snapshot
from .recovery import Journey, provider


INITIAL = {"first.md": b"before\n", "second.md": b"before\n"}
PATCH = "".join(change(path) for path in INITIAL)
UPDATED = {name: b"after\n" for name in INITIAL}


class RestoreProvider(Fixture):
    followups = []

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last["role"] == "tool":
            self.followups.append(last["content"])
            self.chat_choice({"content": DONE})
        else:
            self.chat_choice(tool_call("two-edits", "files_patch", {"patch": PATCH}), "tool_calls")


def inject(journey, filename, *args):
    trace = journey.workspace.parent / filename
    command = ["-f", "-e", "trace=renameat2", "-e", "inject=renameat2:error=EIO:signal=SIGKILL:when=2",
               "-o", str(trace), str(BINARY), *journey.arguments, *args]
    return trace, command


def assert_fault(trace):
    log = trace.read_text()
    assert "killed by SIGKILL" in log, log
    assert log.count("RENAME_EXCHANGE") >= 2, log


def pending(journey, session):
    return json.loads(journey.cli("sessions", "pending", session, "--json").stdout)


def retained_backups(journey, *expected):
    paths = sorted(journey.workspace.glob(".alsvith-recovery-*"))
    retained = {path.name: path.read_bytes() for path in paths}
    assert list(retained.values()) == list(expected), retained
    return retained


def traced_terminal(journey, command):
    terminal = pexpect.spawn("strace", command, env=journey.env, encoding="utf-8",
                             timeout=12, dimensions=(29, 118))
    terminal.logfile_read = Display(118, 29)
    return terminal


def crash_edit(journey):
    journey.file.unlink()
    files(journey.workspace, INITIAL)
    trace, command = inject(journey, "edit.trace")
    with traced_terminal(journey, command) as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, APPLY)
        wait_for(terminal, "Review pending | files_patch")
        session = session_of(journey)
        request, = json.loads(journey.cli("queue", "list", session, "--json").stdout)
        request = request["request_id"]
        terminal.sendcontrol("y")
        terminal.expect(pexpect.EOF)
    assert_fault(trace)
    [entry] = saved_edits(journey, session)
    edit = entry["id"]
    assert entry["state"] == "pending" and pending(journey, session)[0]["id"] == edit
    assert (journey.workspace / "first.md").read_bytes() == UPDATED["first.md"]
    assert (journey.workspace / "second.md").read_bytes() == INITIAL["second.md"]
    return session, request, edit


def restore_interrupted_edit(root, server):
    def configure(settings):
        settings["workspace"] = {"edit_history": {"max_entries": 0}}

    journey = Journey(root, "original-crash", server.server_port, configure)
    session, request, edit = crash_edit(journey)

    plan = preview(journey, session, edit)
    assert plan["changes"] == 1 and plan["unchanged"] == ["second.md"]
    displaced = journey.workspace / next(path for path in plan["recovery_files"] if path.endswith("-1"))
    assert displaced.read_bytes() == INITIAL["first.md"]
    displaced.write_bytes(b"A distinct displaced version.\n")
    conflict = journey.cli("sessions", "restore", session, edit, check=False)
    assert conflict.returncode != 0 and "different displaced version" in conflict.stderr, conflict.stderr
    assert (journey.workspace / "first.md").read_bytes() == UPDATED["first.md"]
    displaced.write_bytes(INITIAL["first.md"])

    archived = journey.workspace.parent / "retained"
    archived.mkdir()
    for path in plan["recovery_files"]:
        (journey.workspace / path).rename(archived / path)
    plan = preview(journey, session, edit)
    assert not plan["recovery_files"]
    assert json.loads(approve(journey, plan).stdout)["changes"] == 1
    snapshot(journey, INITIAL)
    assert not saved_edits(journey, session) and not pending(journey, session)

    history = journey.events(session)
    assert sum(event["event"] == "tool_started" for event in history) == 1
    assert any(event["event"] == "effect_acknowledged" and event.get("restored") for event in history)
    journey.cli("queue", "recover", request)
    history = journey.events(session)
    assert sum(event["event"] == "tool_started" for event in history) == 1
    assert "operator restored the original workspace files" in RestoreProvider.followups[-1].lower()
    snapshot(journey, INITIAL)


def open_chat_restore(terminal, summary):
    turn(terminal, "/edits")
    wait_for(terminal, "Saved workspace edits")
    wait_for(terminal, "1/1")
    terminal.send("\r")
    wait_for(terminal, summary)
    wait_for(terminal, "Ctrl+Y restore")


def restore_interrupted_in_chat(root, server):
    journey = Journey(root, "chat-crash", server.server_port)
    session, request, edit = crash_edit(journey)
    retained = retained_backups(journey, INITIAL["first.md"], UPDATED["second.md"])
    with journey.tty() as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {session}")
        wait_for(terminal, "Effect pending")
        open_chat_restore(terminal, "1 path to restore · 1 already original")
        wait_for(terminal, "Retained recovery files")
        assert (journey.workspace / "first.md").read_bytes() == UPDATED["first.md"]
        terminal.sendcontrol("y")
        wait_for(terminal, "Saved edit restored")
        snapshot(journey, INITIAL | retained)
        assert not pending(journey, session)
        assert saved_edits(journey, session)[0]["id"] == edit
        terminal.send("\x1b")
        wait_for(terminal, "Workspace edit restored")
        wait_for(terminal, "Effect pending", present=False)

        turn(terminal, "/queue")
        wait_for(terminal, "Recover interrupted turn")
        terminal.send("\r")
        wait_for(terminal, DONE)
        wait_for(terminal, "Ready")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    assert journey.receipt(request)["status"] == "completed"
    assert sum(event["event"] == "tool_started" for event in journey.events(session)) == 1
    assert "operator restored the original workspace files" in RestoreProvider.followups[-1].lower()
    snapshot(journey, INITIAL | retained)


def cancel_restore_in_chat(root, server):
    journey = Journey(root, "chat-cancel", server.server_port)
    journey.file.unlink()
    files(journey.workspace, INITIAL)
    session = confirm_patch(journey)
    [entry] = saved_edits(journey, session)
    trace = journey.workspace.parent / "cancel.trace"
    command = ["-f", "-e", "trace=renameat2", "-e", "inject=renameat2:delay_exit=2s:when=1",
               "-o", str(trace), str(BINARY), *journey.arguments]
    with traced_terminal(journey, command) as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {session}")
        wait_for(terminal, DONE)
        open_chat_restore(terminal, "2 paths to restore")
        terminal.sendcontrol("y")
        wait_for(terminal, "Restoring files · Ctrl+C cancel")
        wait_for_value(lambda: (journey.workspace / "first.md").read_bytes() == INITIAL["first.md"])
        terminal.sendcontrol("c")
        wait_for(terminal, "Restore stopped")
        wait_for(terminal, "edit cancelled before publication")
        assert (journey.workspace / "second.md").read_bytes() == UPDATED["second.md"]
        assert pending(journey, session)[0]["id"] == entry["id"]
        retained = retained_backups(journey, UPDATED["first.md"])
        terminal.send("\x1b")
        wait_for(terminal, "Saved workspace edits")
        terminal.send("\r")
        wait_for(terminal, "1 path to restore · 1 already original")
        wait_for(terminal, "Ctrl+Y restore")
        terminal.sendcontrol("y")
        wait_for(terminal, "Saved edit restored")
        snapshot(journey, INITIAL | retained)
        assert not pending(journey, session)
    assert saved_edits(journey, session)[0]["state"] == "restored"


def resume_interrupted_restore(root, server):
    journey = Journey(root, "restore-crash", server.server_port)
    journey.file.unlink()
    files(journey.workspace, INITIAL)
    session = confirm_patch(journey)
    [entry] = saved_edits(journey, session)
    edit = entry["id"]
    first = preview(journey, session, edit)
    trace, command = inject(journey, "restore.trace", "sessions", "restore", session, edit,
                            "--approve", first["confirmation"])
    interrupted = subprocess.run(["strace", *command], env=journey.env, capture_output=True,
                                 timeout=12, text=True)
    assert interrupted.returncode != 0
    assert_fault(trace)
    [entry] = saved_edits(journey, session)
    assert entry["state"] == "pending"
    assert pending(journey, session)[0]["id"] == edit
    assert (journey.workspace / "first.md").read_bytes() == INITIAL["first.md"]
    assert (journey.workspace / "second.md").read_bytes() == UPDATED["second.md"]
    assert approve(journey, first, check=False).returncode != 0

    next_plan = preview(journey, session, edit)
    assert next_plan["changes"] == 1 and next_plan["unchanged"] == ["first.md"]
    assert json.loads(approve(journey, next_plan).stdout)["changes"] == 1
    assert all((journey.workspace / name).read_bytes() == data for name, data in INITIAL.items())
    assert not pending(journey, session)
    assert saved_edits(journey, session)[0]["state"] == "restored"


def snapshot_transaction_failures(root, server):
    journey = Journey(root, "snapshot-transactions", server.server_port)
    journey.file.unlink()
    files(journey.workspace, INITIAL)
    database = journey.workspace.parent / "data" / "sessions.sqlite3"
    with journey.tty() as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, APPLY)
        wait_for(terminal, "Review pending | files_patch")
        rejected = session_of(journey)
        with sqlite3.connect(database) as db:
            db.execute("""CREATE TRIGGER refuse_second_original BEFORE INSERT ON workspace_edit_files
                WHEN NEW.position = 1 BEGIN SELECT RAISE(FAIL, 'fixture capture error'); END""")
        terminal.sendcontrol("y")
        wait_for(terminal, DONE)
        wait_for(terminal, "Ready")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    snapshot(journey, INITIAL)
    assert not saved_edits(journey, rejected) and not pending(journey, rejected)
    failure, = [event["result"] for event in journey.events(rejected) if event["event"] == "tool_finished"]
    assert failure["status"] == "failed" and "fixture capture error" in failure["content"]
    with sqlite3.connect(database) as db:
        assert db.execute("SELECT count(*) FROM workspace_edit_files").fetchone() == (0,)
        db.execute("DROP TRIGGER refuse_second_original")

    session = str(uuid4())
    journey.cli("--policy", "approve-for-me", "run", "--request-id", session, APPLY)
    snapshot(journey, UPDATED)
    [entry] = saved_edits(journey, session)
    plan = preview(journey, session, entry["id"])
    with sqlite3.connect(database) as db:
        db.execute("""CREATE TRIGGER refuse_restore_receipt BEFORE UPDATE OF restored_at ON workspace_edits
            BEGIN SELECT RAISE(FAIL, 'fixture receipt error'); END""")
    failure = approve(journey, plan, check=False)
    assert failure.returncode != 0 and "could not commit the restore receipt" in failure.stderr
    snapshot(journey, INITIAL)
    assert pending(journey, session)[0]["id"] == entry["id"]
    original_inodes = {name: (journey.workspace / name).stat().st_ino for name in INITIAL}
    with sqlite3.connect(database) as db:
        db.execute("DROP TRIGGER refuse_restore_receipt")
    fresh = preview(journey, session, entry["id"])
    assert fresh["changes"] == 0 and set(fresh["unchanged"]) == set(INITIAL)
    assert json.loads(approve(journey, fresh).stdout)["changes"] == 0
    assert original_inodes == {name: (journey.workspace / name).stat().st_ino for name in INITIAL}
    assert not pending(journey, session) and saved_edits(journey, session)[0]["state"] == "restored"


def restore_faults(root):
    RestoreProvider.followups.clear()
    with provider(RestoreProvider) as server:
        try:
            restore_interrupted_edit(root, server)
            resume_interrupted_restore(root, server)
            snapshot_transaction_failures(root, server)
            restore_interrupted_in_chat(root, server)
            cancel_restore_in_chat(root, server)
        finally:
            server.shutdown()
    print("A killed edit restored from SQLite without its sibling backups. A killed restore continued with a fresh preview.")
    print("A failed snapshot transaction blocked publication. A failed restore receipt was finalized without rewriting files.")
    print("The terminal restored a killed edit and recovered the turn, then resumed a restore after Ctrl+C stopped publication.")
