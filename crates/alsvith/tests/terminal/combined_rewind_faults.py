from contextlib import contextmanager
from pathlib import Path
import sqlite3

from .combined_rewind import configure, rewind_command, seed
from .conversation_revisions import json_cli
from .edit_restore_faults import pending
from .recovery import Journey, provider
from .workspace_redo import redo_args
from .workspace_redo_faults import crash_paths
from .workspace_rewind import AFTER, EARLIER, FIRST, FOLLOW, ORIGINAL, RewindProvider, turns


@contextmanager
def reject_receipt(journey, event):
    database = Path(journey.arguments[3]) / "sessions.sqlite3"
    with sqlite3.connect(database) as db:
        db.execute(f"""CREATE TRIGGER reject_combined_receipt BEFORE INSERT ON events
            WHEN json_extract(NEW.body, '$.event') = '{event}'
            BEGIN SELECT RAISE(FAIL, 'fixture rejected the workspace receipt'); END""")
    try:
        yield
    finally:
        with sqlite3.connect(database) as db:
            db.execute("DROP TRIGGER reject_combined_receipt")


def combined_rewind_faults(root):
    with provider(RewindProvider) as server:
        journey = Journey(root, "combined-rewind-faults", server.server_port, configure)
        try:
            session, initial = seed(journey)
            first = journey.workspace / "first.md"
            second = journey.workspace / "second.md"
            command = rewind_command(session, initial[FIRST])
            plan = json_cli(journey, *command)
            approval = (*command, "--approve", plan["confirmation"], "--json")
            crash_paths(journey, "combined-rewind-kill.trace", approval)
            assert first.read_bytes() == ORIGINAL["first.md"]
            assert second.read_bytes() == AFTER["second.md"]
            assert turns(journey, session) == initial
            operation, = pending(journey, session)
            assert "--conversation" in operation["description"]
            blocked = journey.cli("run", "--resume", session, "--enqueue", FOLLOW, check=False)
            assert blocked.returncode != 0 and "--conversation" in blocked.stderr, blocked
            compact = journey.cli("compact", session, check=False)
            assert compact.returncode != 0 and "--conversation" in compact.stderr, compact
            chat = journey.cli("sessions", "revise", session, "--before", str(initial[FIRST]), check=False)
            assert chat.returncode != 0 and "outstanding effects" in chat.stderr, chat
            files_only = journey.cli(*command[:-1], check=False)
            assert files_only.returncode != 0 and "--conversation" in files_only.stderr, files_only

            remaining = json_cli(journey, *command)
            assert remaining["pending"] == operation["id"] and remaining["changes"] == 1
            with reject_receipt(journey, "workspace_rewound"):
                failed = journey.cli(*command, "--approve", remaining["confirmation"], check=False)
                assert failed.returncode != 0 and "could not commit the rewind receipt" in failed.stderr
                assert turns(journey, session) == initial
                assert json_cli(journey, "sessions", "history", session) == []
                assert pending(journey, session)[0]["id"] == operation["id"]

            done = json_cli(journey, *command)
            assert done["changes"] == 0 and done["unchanged"] == ["first.md", "second.md"]
            inodes = (first.stat().st_ino, second.stat().st_ino)
            receipt = json_cli(journey, *command, "--approve", done["confirmation"])
            assert receipt["id"] == operation["id"] and receipt["changes"] == 0
            assert (first.stat().st_ino, second.stat().st_ino) == inodes
            rewound = {EARLIER: initial[EARLIER]}
            assert turns(journey, session) == rewound and not pending(journey, session)

            redo = json_cli(journey, "sessions", "redo", session)
            assert redo["conversation"]["target"]["view"] == receipt["conversation"]["preserved"]
            crash_paths(journey, "combined-redo-kill.trace", redo_args(redo))
            assert first.read_bytes() == AFTER["first.md"]
            assert second.read_bytes() == ORIGINAL["second.md"]
            assert turns(journey, session) == rewound
            retry = json_cli(journey, "sessions", "redo", session)
            assert retry["pending"] == operation["id"] and retry["changes"] == 1
            with reject_receipt(journey, "workspace_redone"):
                failed = journey.cli(*redo_args(retry), check=False)
                assert failed.returncode != 0 and "could not commit the redo receipt" in failed.stderr
                assert turns(journey, session) == rewound and pending(journey, session)
            done = json_cli(journey, "sessions", "redo", session)
            assert done["changes"] == 0
            inodes = (first.stat().st_ino, second.stat().st_ino)
            json_cli(journey, "sessions", "redo", session, "--approve", done["confirmation"])
            assert (first.stat().st_ino, second.stat().st_ino) == inodes
            assert turns(journey, session) == initial and not pending(journey, session)
        finally:
            server.shutdown()
    print("Process kills and failed receipts preserved both pending revisions. Recovery committed history with the files without rewriting settled paths.")
