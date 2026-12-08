import json
import os
from uuid import uuid4

import pexpect

from .edit_restore import saved_edits
from .fixture import Fixture, tool_call, turn, wait_for
from .patches import change, files, session_of, snapshot
from .recovery import Journey, provider


EARLIER = "Update the workshop index."
FIRST = "Revise the agenda draft."
SECOND = "Publish both workshop notes."
FOLLOW = "Which edits are still applied?"
DONE = "The workshop update is recorded."
ORIGINAL = {
    "first.md": b"initial\n",
    "second.md": b"initial\n",
    "index.md": b"original index\n",
}
AFTER = {"first.md": b"final\n", "second.md": b"final\n", "index.md": b"updated index\n"}
FIRST_PATCH = change("first.md", "initial", "draft")
SECOND_PATCH = change("first.md", "draft", "final") + change("second.md", "initial", "final")
EARLIER_PATCH = change("index.md", "original index", "updated index")


class RewindProvider(Fixture):
    patches = {EARLIER: EARLIER_PATCH, FIRST: FIRST_PATCH, SECOND: SECOND_PATCH}

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last["role"] == "tool":
            self.chat_choice({"content": DONE})
        elif last["content"] == FOLLOW:
            self.chat_choice({"content": "Read the current workspace before editing again."})
        else:
            patch = self.patches[last["content"]]
            self.chat_choice(tool_call("workshop-edit", "files_patch", {"patch": patch}), "tool_calls")


def turns(journey, session):
    points = json.loads(journey.cli("sessions", "turns", session, "--json").stdout)
    return {entry["prompt"]: entry["sequence"] for entry in points}


def preview_rewind(journey, session, before):
    return json.loads(journey.cli("sessions", "rewind", session, "--before", str(before), "--json").stdout)


def approve_args(plan):
    return ("sessions", "rewind", plan["session"], "--before", str(plan["before"]),
            "--approve", plan["confirmation"], "--json")


def configure_rewind(settings):
    settings["ui"] = {
        "layout": "split",
        "keys": {
            "global": {"f8": {"action": "session.rewind", "args": {
                "query": FIRST, "placement": "inspector", "sort_by": "source_order",
            }}},
            "pickers": {"rewinds": {"f9": "picker.accept"}},
            "review": {"ctrl+y": "none", "f6": "review.approve"},
        },
    }


def terminal_rewind(root):
    class TerminalProvider(RewindProvider):
        requests = []
        patches = RewindProvider.patches | {
            FIRST: FIRST_PATCH
            + "--- /dev/null\n+++ b/temporary.md\n@@ -0,0 +1 @@\n+temporary\n",
            SECOND: SECOND_PATCH
            + "--- a/temporary.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-temporary\n"
            + "--- a/retired.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-retired\n"
            + "--- /dev/null\n+++ b/published.md\n@@ -0,0 +1 @@\n+published\n",
        }

    with provider(TerminalProvider) as server:
        journey = Journey(root, "rewind-interactive", server.server_port, configure_rewind)
        journey.file.unlink()
        files(journey.workspace, ORIGINAL | {"retired.md": b"retired\n"})
        try:
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                for prompt in (EARLIER, FIRST, SECOND):
                    turn(terminal, prompt)
                    wait_for(terminal, "Review pending | files_patch")
                    terminal.send("\x1b[17~")
                    wait_for(terminal, "Ready")
                session = session_of(journey)
                sequences = turns(journey, session)
                intents = [event["id"] for event in journey.events(session) if event["event"] == "tool_started"]
                assert len(intents) == 3
                plan = preview_rewind(journey, session, sequences[FIRST])
                assert plan["changes"] == 4 and plan["edits"] == intents[1:], plan
                assert plan["unchanged"] == ["temporary.md"] and "index.md" not in plan["diff"]
                assert "-final\n+initial" in plan["diff"] and "-draft" not in plan["diff"], plan["diff"]
                assert "+++ /dev/null" in plan["diff"] and "--- /dev/null" in plan["diff"]
                changed = AFTER | {"published.md": b"published\n"}
                snapshot(journey, changed)

                turn(terminal, "/rewind")
                wait_for(terminal, "Rewind workspace to a turn")
                wait_for(terminal, SECOND)
                terminal.send("\x1b")
                wait_for(terminal, "Rewind workspace to a turn", present=False)
                terminal.send("Keep this draft")
                terminal.send("\x1b[19~")
                wait_for(terminal, "Rewind workspace to a turn")
                wait_for(terminal, "1/1")
                terminal.send("\x1b[20~")
                wait_for(terminal, "4 paths to restore · 2 saved edits · 1 already original")
                wait_for(terminal, "F6 restore")
                replacement = journey.workspace / "new-inode"
                replacement.write_bytes(changed["second.md"])
                replacement.chmod(0o644)
                os.replace(replacement, journey.workspace / "second.md")
                terminal.send("\x1b[17~")
                wait_for(terminal, "restore preview changed")
                snapshot(journey, changed)
                terminal.send("\x1b")
                wait_for(terminal, "Rewind workspace to a turn")
                terminal.send("\x1b[20~")
                wait_for(terminal, "F6 restore")
                terminal.send("\x1b[17~")
                wait_for(terminal, "Workspace rewound before turn")
                snapshot(journey, ORIGINAL | {"index.md": AFTER["index.md"], "retired.md": b"retired\n"})
                terminal.send("\x1b")
                wait_for(terminal, "Keep this draft")
                wait_for(terminal, "Workspace rewound")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0

            entries = {entry["id"]: entry["state"] for entry in saved_edits(journey, session)}
            assert entries == {intents[0]: "applied", intents[1]: "restored", intents[2]: "restored"}
            receipt, = [event for event in journey.events(session) if event["event"] == "workspace_rewound"]
            assert receipt["before"] == sequences[FIRST] and receipt["edits"] == intents[1:]
            assert turns(journey, session) == sequences
            repeated = journey.cli(*approve_args(plan), check=False)
            assert repeated.returncode != 0 and "no applied workspace edits" in repeated.stderr

            journey.cli("run", "--resume", session, FOLLOW)
            request, = [
                request for request in TerminalProvider.requests
                if request["messages"][-1].get("content") == FOLLOW
            ]
            results = [message["content"] for message in request["messages"] if message["role"] == "tool"]
            assert len(results) == 3 and "Saved index.md" in results[0], results
            assert all("operator restored the original workspace files" in result for result in results[1:]), results
        finally:
            server.shutdown()


def blocked_rewinds(root):
    class DriftProvider(RewindProvider):
        patches = {FIRST: FIRST_PATCH, SECOND: change("first.md", "manual", "final")}

    with provider(DriftProvider) as server:
        try:
            for expires in (False, True):
                def configure(settings):
                    settings["defaults"] = {"policy": "approve-for-me"}
                    if expires:
                        settings["workspace"] = {"edit_history": {"max_entries": 1}}

                journey = Journey(root, f"rewind-blocked-{expires}", server.server_port, configure)
                files(journey.workspace, ORIGINAL)
                session = str(uuid4())
                journey.cli("run", "--request-id", session, FIRST)
                (journey.workspace / "first.md").write_text("manual\n")
                journey.cli("run", "--resume", session, SECOND)
                points = turns(journey, session)
                blocked = journey.cli("sessions", "rewind", session, "--before", str(points[FIRST]), check=False)
                problem = "no retained snapshot" if expires else "changed between saved edits"
                assert blocked.returncode != 0 and problem in blocked.stderr, blocked.stderr
                assert (journey.workspace / "first.md").read_text() == "final\n"
                assert preview_rewind(journey, session, points[SECOND])["changes"] == 1

                branch = journey.cli("sessions", "branch", session).stdout.strip()
                inherited = journey.cli("sessions", "rewind", branch, "--before", str(points[SECOND]), check=False)
                assert inherited.returncode != 0 and "choose a locally recorded turn" in inherited.stderr
        finally:
            server.shutdown()


def compacted_rewind(root):
    recent = "Record a recent workshop decision."
    old_summary = "The workshop drafts were published in final form."
    restored_summary = "The operator reversed both workshop edits."

    class CompactionProvider(RewindProvider):
        requests = []

        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if not request.get("tools"):
                restored = "operator restored the original workspace files" in latest["content"]
                self.chat_choice({"content": restored_summary if restored else old_summary})
            elif latest.get("content") == recent:
                self.chat_choice({"content": "Decision recorded."})
            else:
                super().send_chat_reply(request)

    def configure(settings):
        settings["defaults"] = {"policy": "approve-for-me"}
        settings["agents"]["general"]["context"] = {"compaction": {"keep_recent_turns": 1}}

    with provider(CompactionProvider) as server:
        journey = Journey(root, "rewind-compacted", server.server_port, configure)
        files(journey.workspace, ORIGINAL)
        session = str(uuid4())
        try:
            journey.cli("run", "--request-id", session, FIRST)
            journey.cli("run", "--resume", session, SECOND)
            journey.cli("run", "--resume", session, recent)
            points = turns(journey, session)
            journey.cli("compact", session)
            checkpoint, = [event["checkpoint"] for event in journey.events(session)
                           if event["event"] == "context_checkpoint"]
            assert points[SECOND] < checkpoint["through_sequence"] < points[recent]
            assert checkpoint["summary"] == old_summary
            before = len(CompactionProvider.requests)
            journey.cli("run", "--resume", session, FOLLOW)
            assert old_summary in json.dumps(CompactionProvider.requests[before]["messages"])

            plan = preview_rewind(journey, session, points[FIRST])
            journey.cli(*approve_args(plan))
            before = len(CompactionProvider.requests)
            journey.cli("run", "--resume", session, FOLLOW)
            messages = CompactionProvider.requests[before]["messages"]
            assert old_summary not in json.dumps(messages)
            results = [message["content"] for message in messages if message["role"] == "tool"]
            assert len(results) == 2 and all("operator restored the original workspace files" in result
                                           for result in results), results
            assert any(message.get("content") == recent for message in messages)

            journey.cli("compact", session)
            journey.cli("run", "--resume", session, FOLLOW)
            assert restored_summary in json.dumps(CompactionProvider.requests[-1]["messages"])
            redo = json.loads(journey.cli("sessions", "redo", session, "--json").stdout)
            journey.cli("sessions", "redo", session, "--approve", redo["confirmation"])
            journey.cli("run", "--resume", session, FOLLOW)
            reapplied = CompactionProvider.requests[-1]["messages"]
            assert restored_summary not in json.dumps(reapplied)
            results = [message["content"] for message in reapplied if message["role"] == "tool"]
            assert len(results) == 2 and all("operator restored" not in result for result in results)
        finally:
            server.shutdown()


def workspace_rewinds(root):
    terminal_rewind(root)
    blocked_rewinds(root)
    compacted_rewind(root)
    print("A configurable terminal rewind collapsed successive edits, preserved an earlier edit and the transcript, and passed updated receipts to inference.")
    print("Rewind refused a same-content inode swap, a gap between edit snapshots, a pruned snapshot, and inherited edits.")
    print("Rewind and redo both invalidated earlier compaction checkpoints and projected the current edit receipts.")
