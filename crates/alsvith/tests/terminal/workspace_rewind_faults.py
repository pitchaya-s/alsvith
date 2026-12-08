import json
from pathlib import Path
import sqlite3
import subprocess
import threading
from uuid import uuid4

from .edit_restore import preview, saved_edits
from .edit_restore_faults import assert_fault, inject, pending, retained_backups
from .fixture import local_settings, turn, wait_for, write_config
from .patches import files, snapshot
from .recovery import Journey, kill_owner, provider
from .workspace_redo import preview_redo, redo_args
from .workspace_rewind import (
    AFTER, EARLIER, FIRST, ORIGINAL, SECOND, RewindProvider, approve_args, preview_rewind, turns,
)


def automatic(settings):
    settings["defaults"] = {"policy": "approve-for-me"}


def crash_mid_rewind(root):
    with provider(RewindProvider) as server:
        journey = Journey(root, "rewind-crash", server.server_port, automatic)
        journey.file.unlink()
        files(journey.workspace, ORIGINAL)
        session = str(uuid4())
        journey.cli("run", "--request-id", session, FIRST)
        journey.cli("run", "--resume", session, SECOND)
        before = turns(journey, session)[FIRST]
        final = AFTER | {"index.md": ORIGINAL["index.md"]}
        snapshot(journey, final)
        initial = preview_rewind(journey, session, before)
        assert initial["changes"] == 2 and len(initial["edits"]) == 2
        trace, command = inject(journey, "rewind.trace", *approve_args(initial))
        try:
            crashed = subprocess.run(
                ["strace", *command], env=journey.env, capture_output=True, text=True, timeout=10,
            )
            assert crashed.returncode != 0
            assert_fault(trace)
            retained = retained_backups(journey, AFTER["first.md"], ORIGINAL["second.md"])
            assert (journey.workspace / "first.md").read_bytes() == ORIGINAL["first.md"]
            assert (journey.workspace / "second.md").read_bytes() == AFTER["second.md"]
            effect, = pending(journey, session)
            assert f"--before {before}" in effect["description"]
            fresh = preview_rewind(journey, session, before)
            assert fresh["pending"] == effect["id"] and fresh["edits"] == initial["edits"]
            assert fresh["changes"] == 1 and fresh["unchanged"] == ["first.md"]
            assert set(fresh["recovery_files"]) == set(retained)
            assert journey.cli(*approve_args(initial), check=False).returncode != 0
            wrong = journey.cli("sessions", "rewind", session, "--before",
                                str(turns(journey, session)[SECOND]), check=False)
            assert wrong.returncode != 0 and effect["id"] in wrong.stderr
            single = journey.cli("sessions", "restore", session, initial["edits"][0], check=False)
            assert single.returncode != 0 and effect["id"] in single.stderr

            settings = local_settings(server.server_port, tool_mode="compatible")
            automatic(settings)
            settings["workspace"] = {"edit_history": {"max_entries": 1}}
            write_config(Path(journey.arguments[1]), settings)
            journey.cli("run", EARLIER)
            assert set(initial["edits"]) == {entry["id"] for entry in saved_edits(journey, session)}

            database = Path(journey.arguments[3]) / "sessions.sqlite3"
            with sqlite3.connect(database) as connection:
                connection.execute("""CREATE TRIGGER fail_rewind_receipt BEFORE INSERT ON events
                    WHEN json_extract(NEW.body, '$.event') = 'workspace_rewound'
                    BEGIN SELECT RAISE(FAIL, 'fixture could not save the rewind receipt'); END""")
            fresh = preview_rewind(journey, session, before)
            first_inode = (journey.workspace / "first.md").stat().st_ino
            failed = journey.cli(*approve_args(fresh), check=False)
            assert failed.returncode != 0 and "could not commit the rewind receipt" in failed.stderr, failed.stderr
            assert (journey.workspace / "first.md").stat().st_ino == first_inode
            assert (journey.workspace / "second.md").read_bytes() == ORIGINAL["second.md"]
            assert pending(journey, session)[0]["id"] == effect["id"]
            assert all(entry["state"] == "applied" for entry in saved_edits(journey, session))
            assert not any(event["event"] == "workspace_rewound" for event in journey.events(session))

            with sqlite3.connect(database) as connection:
                connection.execute("DROP TRIGGER fail_rewind_receipt")
            final_preview = preview_rewind(journey, session, before)
            assert final_preview["changes"] == 0 and set(final_preview["unchanged"]) == {"first.md", "second.md"}
            second_inode = (journey.workspace / "second.md").stat().st_ino
            receipt = json.loads(journey.cli(*approve_args(final_preview)).stdout)
            assert receipt["changes"] == 0 and receipt["id"] == effect["id"]
            assert set(receipt["recovery_files"]) == set(retained)
            assert (journey.workspace / "first.md").stat().st_ino == first_inode
            assert (journey.workspace / "second.md").stat().st_ino == second_inode
            assert not pending(journey, session)
            with sqlite3.connect(database) as connection:
                assert connection.execute("SELECT count(*) FROM workspace_rewinds").fetchone() == (0,)
            assert all(entry["state"] == "restored" for entry in saved_edits(journey, session))
            snapshot(journey, ORIGINAL | retained | {"index.md": AFTER["index.md"]})
        finally:
            server.shutdown()


def recover_after_rewind(root, *, redo=False):
    second_sent = threading.Event()
    release = threading.Event()
    recovery_requests = []

    class InterruptedProvider(RewindProvider):
        def send_chat_reply(self, request):
            messages = request["messages"]
            if (messages[-1]["role"] == "tool"
                    and any(message.get("content") == SECOND for message in messages)):
                if not second_sent.is_set():
                    second_sent.set()
                    release.wait(timeout=16)
                    return
                recovery_requests.append(messages)
            super().send_chat_reply(request)

    with provider(InterruptedProvider) as server:
        journey = Journey(root, f"rewind-interrupted-run-{redo}", server.server_port, automatic)
        journey.file.unlink()
        files(journey.workspace, ORIGINAL)
        session = str(uuid4())
        try:
            journey.cli("run", "--request-id", session, FIRST)
            before = turns(journey, session)[FIRST]
            with journey.tty() as owner:
                wait_for(owner, "Ask a question")
                turn(owner, f"/resume {session}")
                wait_for(owner, FIRST)
                turn(owner, SECOND)
                assert second_sent.wait(timeout=10), owner.logfile_read.text()
                active = [
                    event for event in journey.events(session)
                    if event["event"] == "tool_finished" and event["result"]["status"] == "completed"
                ]
                assert len(active) == 2
                request = active[-1]["run_id"]
                kill_owner(owner)
            assert journey.receipt(request)["status"] == "interrupted"
            plan = preview_rewind(journey, session, before)
            assert len(plan["edits"]) == plan["changes"] == 2
            journey.cli(*approve_args(plan))
            snapshot(journey, ORIGINAL)
            expected = ORIGINAL
            if redo:
                journey.cli(*redo_args(preview_redo(journey, session)))
                expected = AFTER | {"index.md": ORIGINAL["index.md"]}
                snapshot(journey, expected)
            journey.cli("queue", "recover", request)
            assert journey.receipt(request)["status"] == "completed"
            messages, = recovery_requests
            results = [message["content"] for message in messages if message["role"] == "tool"]
            assert len(results) == 2, results
            if redo:
                assert "Saved first.md" in results[0] and "Saved second.md" in results[1], results
            else:
                assert all("operator restored the original workspace files" in result
                           for result in results), results
            snapshot(journey, expected)
            assert sum(event["event"] == "tool_started" for event in journey.events(session)) == 2
        finally:
            release.set()
            server.shutdown()


def rewind_faults(root):
    crash_mid_rewind(root)
    recover_after_rewind(root)
    print("A killed rewind preserved its membership across retention. A failed journal commit resumed with zero file rewrites.")
    print("An interrupted inference recovered after rewind, receiving both amended tool receipts without repeating either edit.")
