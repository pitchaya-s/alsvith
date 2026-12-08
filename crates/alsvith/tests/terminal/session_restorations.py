import json
from uuid import uuid4

from .edit_restore import saved_edits
from .fixture import turn, wait_for
from .patches import files, snapshot
from .recovery import Journey, provider
from .workspace_redo import configure, preview_redo, redo_args, rewind
from .workspace_rewind import FIRST, FOLLOW, ORIGINAL, SECOND, RewindProvider, turns


def inherited_restorations(root):
    class HistoryProvider(RewindProvider):
        requests = []

    def tool_results():
        return [message["content"] for message in HistoryProvider.requests[-1]["messages"]
                if message["role"] == "tool"]

    with provider(HistoryProvider) as server:
        source = Journey(root, "restorations-source", server.server_port, configure)
        receiver = Journey(root, "restorations-receiver", server.server_port, configure)
        source.file.unlink()
        receiver.file.unlink()
        files(source.workspace, ORIGINAL)
        unrelated = ORIGINAL | {"first.md": b"Receiving workspace has its own files.\n"}
        files(receiver.workspace, unrelated)
        session = str(uuid4())
        try:
            source.cli("run", "--request-id", session, FIRST)
            source.cli("run", "--resume", session, SECOND)
            points = turns(source, session)
            ids = [event["id"] for event in source.events(session) if event["event"] == "tool_started"]
            assert len(ids) == 2
            rewind(source, session, points[FIRST])

            fork = source.cli("sessions", "branch", session, "--before", str(points[SECOND])).stdout.strip()
            exported = source.events(fork)
            inherited, = [event for event in exported if event["event"] == "workspace_restorations_inherited"]
            assert inherited["edits"] == ids[:1]
            finished, = [event for event in exported if event["event"] == "tool_finished"]
            assert finished["result"]["status"] == "completed" and "Saved first.md" in finished["result"]["content"]
            with source.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, f"/resume {fork}")
                wait_for(terminal, "Inherited workspace restorations")
                turn(terminal, FOLLOW)
                wait_for(terminal, "Read the current workspace")
                wait_for(terminal, "Ready")
            result, = tool_results()
            assert "operator restored" in result, result
            assert not saved_edits(source, fork)
            assert source.cli("sessions", "redo", fork, check=False).returncode != 0
            snapshot(source, ORIGINAL)

            bundle = root / "restorations.alsvith"
            source.cli("sessions", "export", session, "--bundle", "-o", str(bundle))
            model = json.loads(bundle.read_text())
            assert model["restored_edits"] == ids
            assert all(event["event"] != "workspace_rewound" for turn in model["turns"] for event in turn["events"])
            imported = json.loads(receiver.cli("sessions", "import", str(bundle), "--json").stdout)["session_id"]
            assert not saved_edits(receiver, imported)
            assert receiver.cli("sessions", "redo", imported, check=False).returncode != 0
            receiver.cli("run", "--resume", imported, FOLLOW)
            results = tool_results()
            assert len(results) == 2 and all("operator restored" in result for result in results), results
            snapshot(receiver, unrelated)

            model["restored_edits"].append(str(uuid4()))
            bad = root / "unknown-restoration.alsvith"
            bad.write_text(json.dumps(model))
            sessions = receiver.cli("sessions", "list", "--all", "--json").stdout
            rejected = receiver.cli("sessions", "import", str(bad), check=False)
            assert rejected.returncode != 0 and "outside the bundled turns" in rejected.stderr
            assert receiver.cli("sessions", "list", "--all", "--json").stdout == sessions

            source.cli(*redo_args(preview_redo(source, session)))
            after_redo = source.cli("sessions", "branch", session).stdout.strip()
            assert not any(event["event"] == "workspace_restorations_inherited"
                           for event in source.events(after_redo))
            source.cli("run", "--resume", after_redo, FOLLOW)
            results = tool_results()
            assert len(results) == 2 and "Saved first.md" in results[0] and "operator restored" not in results[1]
            receiver.cli("run", "--resume", imported, FOLLOW)
            assert all("operator restored" in result for result in tool_results())
            snapshot(receiver, unrelated)
        finally:
            server.shutdown()
    print("Forks and portable imports preserved the originals and projected only inherited workspace restorations to the model.")
