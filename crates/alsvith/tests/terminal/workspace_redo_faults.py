import json
from pathlib import Path
import sqlite3
import subprocess
from uuid import uuid4

from .edit_restore import saved_edits
from .edit_restore_faults import assert_fault, inject, pending
from .fixture import local_settings, write_config
from .patches import files
from .recovery import Journey, provider
from .workspace_redo import preview_redo, redo_args
from .workspace_rewind import (
    AFTER, EARLIER, FIRST, ORIGINAL, SECOND, RewindProvider, approve_args, preview_rewind, turns,
)
from .workspace_rewind_faults import automatic, recover_after_rewind


def crash_paths(journey, filename, args):
    trace, command = inject(journey, filename, *args)
    crash = subprocess.run(["strace", *command], env=journey.env,
                           text=True, capture_output=True, timeout=10)
    assert crash.returncode != 0
    assert_fault(trace)


def capture_and_recover_redo(root):
    with provider(RewindProvider) as server:
        journey = Journey(root, "redo-crashes", server.server_port, automatic)
        journey.file.unlink()
        files(journey.workspace, ORIGINAL)
        session = str(uuid4())
        first = journey.workspace / "first.md"
        second = journey.workspace / "second.md"
        database = Path(journey.arguments[3]) / "sessions.sqlite3"
        try:
            journey.cli("run", "--request-id", session, FIRST)
            journey.cli("run", "--resume", session, SECOND)
            before = turns(journey, session)[FIRST]
            undo = preview_rewind(journey, session, before)

            with sqlite3.connect(database) as db:
                db.execute("""CREATE TRIGGER fail_redo_capture BEFORE INSERT ON workspace_redos
                    BEGIN SELECT RAISE(FAIL, 'fixture could not save the displaced files'); END""")
            failed = journey.cli(*approve_args(undo), check=False)
            assert failed.returncode != 0 and "could not save the displaced files" in failed.stderr
            assert not pending(journey, session)
            assert first.read_bytes() == AFTER["first.md"] and second.read_bytes() == AFTER["second.md"]
            with sqlite3.connect(database) as db:
                db.execute("DROP TRIGGER fail_redo_capture")

            crash_paths(journey, "undo-crash.trace", approve_args(undo))
            assert first.read_bytes() == ORIGINAL["first.md"] and second.read_bytes() == AFTER["second.md"]
            saved, = pending(journey, session)
            premature = journey.cli("sessions", "redo", session, check=False)
            assert premature.returncode != 0 and f"sessions rewind {session}" in premature.stderr
            remainder = preview_rewind(journey, session, before)
            assert remainder["changes"] == 1 and remainder["pending"] == saved["id"]
            journey.cli(*approve_args(remainder))
            assert first.read_bytes() == ORIGINAL["first.md"] and second.read_bytes() == ORIGINAL["second.md"]

            redo = preview_redo(journey, session)
            assert redo["redo"] == saved["id"] and redo["changes"] == 2
            crash_paths(journey, "redo-crash.trace", redo_args(redo))
            assert first.read_bytes() == AFTER["first.md"] and second.read_bytes() == ORIGINAL["second.md"]
            effect, = pending(journey, session)
            assert effect["id"] == saved["id"] and f"sessions redo {session}" in effect["description"]
            wrong = journey.cli("sessions", "rewind", session, "--before", str(before), check=False)
            assert wrong.returncode != 0 and f"sessions redo {session}" in wrong.stderr
            stale = journey.cli(*redo_args(redo), check=False)
            assert stale.returncode != 0 and "restore preview changed" in stale.stderr
            rest = preview_redo(journey, session)
            assert rest["pending"] == redo["redo"] and rest["changes"] == 1
            assert rest["unchanged"] == ["first.md"] and len(rest["recovery_files"]) == 2

            settings = local_settings(server.server_port, tool_mode="compatible")
            automatic(settings)
            settings["workspace"] = {"edit_history": {"max_entries": 0}}
            write_config(Path(journey.arguments[1]), settings)
            journey.cli("run", EARLIER)
            assert preview_redo(journey, session) == rest
            assert len(saved_edits(journey, session)) == 2

            with sqlite3.connect(database) as db:
                db.execute("""CREATE TRIGGER fail_redo_receipt BEFORE INSERT ON events
                    WHEN json_extract(NEW.body, '$.event') = 'workspace_redone'
                    BEGIN SELECT RAISE(FAIL, 'fixture could not save the redo receipt'); END""")
            first_inode = first.stat().st_ino
            failed = journey.cli(*redo_args(rest), check=False)
            assert failed.returncode != 0 and "could not commit the redo receipt" in failed.stderr
            assert first.stat().st_ino == first_inode and second.read_bytes() == AFTER["second.md"]
            assert len(pending(journey, session)) == 1
            assert all(entry["state"] == "restored" for entry in saved_edits(journey, session))
            with sqlite3.connect(database) as db:
                db.execute("DROP TRIGGER fail_redo_receipt")

            both = preview_redo(journey, session)
            assert both["changes"] == 0 and both["unchanged"] == ["first.md", "second.md"]
            second_inode = second.stat().st_ino
            receipt = json.loads(journey.cli(*redo_args(both)).stdout)
            assert receipt["redone"] and receipt["id"] == redo["redo"] and receipt["changes"] == 0
            assert receipt["recovery_files"] == rest["recovery_files"]
            assert first.stat().st_ino == first_inode and second.stat().st_ino == second_inode
            assert not pending(journey, session)
            audit = [event["event"] for event in journey.events(session)
                     if event["event"] in {"workspace_rewound", "workspace_redone"}]
            assert audit == ["workspace_rewound", "workspace_redone"]
        finally:
            server.shutdown()


def redo_faults(root):
    capture_and_recover_redo(root)
    recover_after_rewind(root, redo=True)
    print("Rewind captured both original versions before its first write. SIGKILL during undo and redo preserved their pending state.")
    print("A failed redo receipt finalized without another file rewrite, and an interrupted model turn recovered with reapplied tool receipts.")
