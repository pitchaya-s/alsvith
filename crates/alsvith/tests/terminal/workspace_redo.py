import json
import os
from pathlib import Path
from uuid import uuid4

import pexpect

from .edit_restore import saved_edits
from .fixture import local_settings, turn, wait_for, write_config
from .patches import change, files, snapshot
from .recovery import Journey, provider
from .workspace_rewind import (
    AFTER, EARLIER, FIRST, FOLLOW, ORIGINAL, SECOND, SECOND_PATCH, RewindProvider,
    approve_args, preview_rewind, turns,
)


def preview_redo(journey, session):
    return json.loads(journey.cli("sessions", "redo", session, "--json").stdout)


def redo_args(plan):
    return ("sessions", "redo", plan["session"], "--approve", plan["confirmation"], "--json")


def rewind(journey, session, before):
    plan = preview_rewind(journey, session, before)
    return json.loads(journey.cli(*approve_args(plan)).stdout)


def configure(settings):
    settings["defaults"] = {"policy": "approve-for-me"}
    settings["ui"] = {
        "keys": {
            "global": {"f8": "session.redo"},
            "review": {"ctrl+y": "none", "f6": "review.approve"},
        },
    }


def redo_round_trip(root):
    invalid = "Try a patch against a line that no longer exists."
    before_files = ORIGINAL | {"retired.md": b"retired\n", "runner.sh": b"#!/bin/sh\n"}
    after_files = AFTER | {"index.md": ORIGINAL["index.md"], "runner.sh": b"#!/bin/sh\n",
                          "published.md": b"published\n"}

    class RedoProvider(RewindProvider):
        requests = []
        patches = RewindProvider.patches | {
            SECOND: SECOND_PATCH
            + "--- a/retired.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-retired\n"
            + "--- /dev/null\n+++ b/published.md\n@@ -0,0 +1 @@\n+published\n"
            + "diff --git a/runner.sh b/runner.sh\nold mode 100644\nnew mode 100755\n",
            invalid: change("first.md", "missing baseline", "will fail"),
        }

    with provider(RedoProvider) as server:
        journey = Journey(root, "redo-round-trip", server.server_port, configure)
        journey.file.unlink()
        files(journey.workspace, before_files)
        session = str(uuid4())
        try:
            journey.cli("run", "--request-id", session, FIRST)
            journey.cli("run", "--resume", session, SECOND)
            snapshot(journey, after_files, {"runner.sh": 0o744})
            points = turns(journey, session)
            original_events = journey.events(session)
            edit_ids = [event["id"] for event in original_events if event["event"] == "tool_started"]
            assert len(edit_ids) == 2
            later = rewind(journey, session, points[SECOND])
            earlier = rewind(journey, session, points[FIRST])
            assert later["edits"] == edit_ids[1:] and earlier["edits"] == edit_ids[:1]
            snapshot(journey, before_files, {"runner.sh": 0o644})

            denied = journey.cli("--policy", "read-only", "sessions", "redo", session, check=False)
            assert denied.returncode != 0 and "policy withholds workspace restore access" in denied.stderr
            first = preview_redo(journey, session)
            assert first["redo"] == earlier["id"] and first["changes"] == 1

            # A failed new proposal and a read-only conversation turn preserve the stack.
            journey.cli("run", "--resume", session, invalid)
            journey.cli("run", "--resume", session, FOLLOW)
            assert preview_redo(journey, session) == first
            last = RedoProvider.requests[-1]["messages"]
            prior_results = [entry["content"] for entry in last if entry["role"] == "tool"]
            assert sum("operator restored" in result for result in prior_results) == 2

            requests = len(RedoProvider.requests)
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, f"/resume {session}")
                wait_for(terminal, "Resumed conversation")
                turn(terminal, "/redo")
                wait_for(terminal, "Redo workspace rewind")
                wait_for(terminal, "F6 redo")
                terminal.send("\x1b")
                wait_for(terminal, "F6 redo", present=False)
                snapshot(journey, before_files)

                terminal.send("Draft stays here")
                terminal.send("\x1b[19~")
                wait_for(terminal, "1 path to reapply")
                wait_for(terminal, "F6 redo")
                replacement = journey.workspace / "replacement-inode"
                replacement.write_bytes(ORIGINAL["first.md"])
                replacement.chmod(0o644)
                os.replace(replacement, journey.workspace / "first.md")
                terminal.send("\x1b[17~")
                wait_for(terminal, "restore preview changed")
                snapshot(journey, before_files)
                terminal.send("\x1b")
                wait_for(terminal, "Draft stays here")

                terminal.send("\x1b[19~")
                wait_for(terminal, "F6 redo")
                terminal.send("\x1b[17~")
                wait_for(terminal, "Workspace rewind redone")
                wait_for(terminal, "Draft stays here")
                snapshot(journey, before_files | {"first.md": b"draft\n"})
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0 and len(RedoProvider.requests) == requests
            assert {entry["id"]: entry["state"] for entry in saved_edits(journey, session)} == {
                edit_ids[0]: "applied", edit_ids[1]: "restored",
            }

            journey.cli("run", "--resume", session, FOLLOW)
            results = [entry["content"] for entry in RedoProvider.requests[-1]["messages"]
                       if entry["role"] == "tool"]
            assert "Saved first.md" in results[0] and "operator restored" in results[1], results
            second = preview_redo(journey, session)
            assert second["redo"] == later["id"] and second["changes"] == 5, second
            assert "new mode 100744" in second["diff"] and "+++ /dev/null" in second["diff"]
            conflict = journey.workspace / "second.md"
            conflict.write_text("outside update\n")
            stopped = journey.cli(*redo_args(second), check=False)
            assert stopped.returncode != 0 and "changed since the rewind" in stopped.stderr
            snapshot(journey, before_files | {"first.md": b"draft\n", "second.md": b"outside update\n"})
            conflict.write_bytes(before_files["second.md"])
            (journey.workspace / "personal.md").write_text("Unrelated note.\n")
            second = preview_redo(journey, session)
            receipt = json.loads(journey.cli(*redo_args(second)).stdout)
            assert receipt["id"] == later["id"] and receipt["redone"] and receipt["edits"] == edit_ids[1:]
            snapshot(journey, after_files | {"personal.md": b"Unrelated note.\n"}, {"runner.sh": 0o744})
            assert all(entry["state"] == "applied" for entry in saved_edits(journey, session))
            exhausted = journey.cli("sessions", "redo", session, check=False)
            assert exhausted.returncode != 0 and "no retained workspace rewind" in exhausted.stderr

            events = journey.events(session)
            redone = [event["id"] for event in events if event["event"] == "workspace_redone"]
            assert redone == [earlier["id"], later["id"]]
            assert events[:len(original_events)] == original_events
            journey.cli("run", "--resume", session, FOLLOW)
            results = [entry["content"] for entry in RedoProvider.requests[-1]["messages"]
                       if entry["role"] == "tool"]
            assert len(results) == 3 and all("operator restored" not in result for result in results), results

            # The original edits can be rewound again. A successful new edit ends that redo stack.
            repeat = rewind(journey, session, points[FIRST])
            assert repeat["edits"] == edit_ids
            journey.cli("run", "--resume", session, EARLIER)
            replaced = journey.cli("sessions", "redo", session, check=False)
            assert replaced.returncode != 0 and "no retained workspace rewind" in replaced.stderr
        finally:
            server.shutdown()


def workspace_redos(root):
    redo_round_trip(root)
    redo_retention(root)
    print("Workspace redo reapplied two rewinds in order, preserved modes and the terminal draft, and restored the active tool receipts.")
    print("Redo survived a failed proposal and later chat. Drift, read-only policy and a new successful edit withheld it.")


def redo_retention(root):
    with provider(RewindProvider) as server:
        journey = Journey(root, "redo-retention", server.server_port, configure)
        journey.file.unlink()
        files(journey.workspace, ORIGINAL)
        session = str(uuid4())
        try:
            journey.cli("run", "--request-id", session, FIRST)
            journey.cli("run", "--resume", session, SECOND)
            points = turns(journey, session)
            later = rewind(journey, session, points[SECOND])
            earlier = rewind(journey, session, points[FIRST])
            assert preview_redo(journey, session)["redo"] == earlier["id"]

            settings = local_settings(server.server_port, tool_mode="compatible")
            configure(settings)
            settings["workspace"] = {"edit_history": {"max_entries": 1}}
            write_config(Path(journey.arguments[1]), settings)
            journey.cli("run", EARLIER)
            current = preview_redo(journey, session)
            assert current["redo"] == earlier["id"] and current["redo"] != later["id"]
            journey.cli(*redo_args(current))
            assert (journey.workspace / "first.md").read_bytes() == b"draft\n"
            exhausted = journey.cli("sessions", "redo", session, check=False)
            assert exhausted.returncode != 0 and "no retained workspace rewind" in exhausted.stderr
        finally:
            server.shutdown()
