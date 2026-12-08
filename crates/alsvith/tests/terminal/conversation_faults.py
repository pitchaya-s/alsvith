import sqlite3
import subprocess
from pathlib import Path
from uuid import uuid4

from .conversation_revisions import KEPT, LATER, RevisionProvider, json_cli
from .fixture import BINARY
from .recovery import Journey, provider


def kill_on(journey, trace, syscall, descriptor, *arguments):
    command = [
        "strace", "-f", "-yy", "-e", f"trace={syscall}",
        "-e", f"inject={syscall}:error=EIO:signal=SIGKILL:when=1", "-o", trace,
        BINARY, *journey.arguments, *arguments,
    ]
    interrupted = subprocess.run(command, env=journey.env, capture_output=True, timeout=12)
    assert interrupted.returncode != 0
    records = trace.read_text().splitlines()
    assert any("killed by SIGKILL" in line for line in records), records
    assert any(descriptor in line and ("(INJECTED)" in line or "= ?" in line)
               for line in records), records


def conversation_faults(root):
    with provider(RevisionProvider) as server:
        journey = Journey(root, "history-faults", server.server_port)
        session = str(uuid4())
        journey.cli("run", "--request-id", session, KEPT)
        journey.cli("run", "--resume", session, LATER)
        latest, first = json_cli(journey, "sessions", "turns", session)
        args = ("sessions", "revise", session, "--before", str(latest["sequence"]))
        preview = json_cli(journey, *args)
        approve = (*args, "--approve", preview["confirmation"])

        # The open reader keeps SQLite's shared-memory file ready before the writer starts.
        reader = sqlite3.connect(Path(journey.arguments[3]) / "sessions.sqlite3")
        try:
            reader.execute("BEGIN")
            reader.execute("SELECT count(*) FROM events").fetchone()
            kill_on(journey, root / "during-history-write.trace", "pwrite64",
                    "sessions.sqlite3-wal>", *approve, "--json")
            assert json_cli(journey, "sessions", "history", session) == []
            assert json_cli(journey, "sessions", "turns", session) == [latest, first]

            kill_on(journey, root / "before-history-response.trace", "write",
                    "write(1<", *approve, "--json")
            assert json_cli(journey, "sessions", "turns", session) == [first]
            event, = [entry for entry in journey.events(session) if entry["event"] == "conversation_revised"]
            saved, = json_cli(journey, "sessions", "history", session)
            assert event["preserved"] == saved["id"]
            stale = journey.cli(*approve, check=False)
            assert stale.returncode != 0 and "active conversation" in stale.stderr, stale
            assert json_cli(journey, "sessions", "history", session) == [saved]
        finally:
            reader.close()

        restore = ("sessions", "revise", session, "--view", saved["id"])
        preview = json_cli(journey, *restore)
        json_cli(journey, *restore, "--approve", preview["confirmation"])
        assert json_cli(journey, "sessions", "turns", session) == [latest, first]
    print("Conversation fault tests killed the writer during the WAL write and before its reply. The committed view survived its lost reply and the previous view remained recoverable.")
