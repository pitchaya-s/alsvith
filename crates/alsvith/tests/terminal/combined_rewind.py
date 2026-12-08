from uuid import uuid4

from .conversation_revisions import json_cli
from .fixture import turn, wait_for
from .patches import files, snapshot
from .recovery import Journey, provider
from .workspace_rewind import AFTER, EARLIER, FIRST, FOLLOW, ORIGINAL, SECOND, RewindProvider, turns


def configure(settings):
    settings["defaults"] = {"policy": "approve-for-me"}
    settings["ui"] = {"keys": {
        "global": {"f8": {"action": "session.rewind", "args": {
            "include_conversation": True, "stage_prompt": False, "query": FIRST,
        }}},
        "review": {"ctrl+y": "none", "f6": "review.approve"},
    }}


def seed(journey):
    journey.file.unlink()
    files(journey.workspace, ORIGINAL)
    session = str(uuid4())
    journey.cli("run", "--request-id", session, EARLIER)
    journey.cli("run", "--resume", session, FIRST)
    journey.cli("run", "--resume", session, SECOND)
    snapshot(journey, AFTER)
    return session, turns(journey, session)


def rewind_command(session, before):
    return ("sessions", "rewind", session, "--before", str(before), "--conversation")


def combined_rewind(root):
    with provider(RewindProvider) as server:
        journey = Journey(root, "combined-rewind", server.server_port, configure)
        try:
            session, original_turns = seed(journey)
            history_only = ("sessions", "revise", session, "--before", str(original_turns[SECOND]))
            hidden = json_cli(journey, *history_only)
            json_cli(journey, *history_only, "--approve", hidden["confirmation"])
            assert SECOND not in turns(journey, session)
            snapshot(journey, AFTER)

            command = rewind_command(session, original_turns[FIRST])
            preview = json_cli(journey, *command)
            assert preview["include_conversation"] is True
            assert preview["conversation"]["leaving"] == 1
            assert preview["changes"] == 2 and len(preview["edits"]) == 2, preview
            refused = journey.cli("--policy", "read-only", *command, "--approve",
                                  preview["confirmation"], check=False)
            assert refused.returncode != 0 and "withholds workspace restore" in refused.stderr
            journey.cli("run", "--resume", session, FOLLOW)
            before_rewind = turns(journey, session)
            stale = journey.cli(*command, "--approve", preview["confirmation"], check=False)
            assert stale.returncode != 0 and "restore preview changed" in stale.stderr, stale

            with journey.tty() as terminal, journey.tty() as peer:
                for view in (terminal, peer):
                    wait_for(view, "Ask a question")
                    turn(view, f"/resume {session}")
                    wait_for(view, "Read the current workspace before editing again.")
                peer.send("Keep these workshop notes")
                turn(terminal, f"/rewind-all {FIRST}")
                wait_for(terminal, "Rewind conversation and workspace")
                wait_for(terminal, "1/1")
                terminal.send("\r")
                wait_for(terminal, "F6 restore")
                wait_for(terminal, "2 turns set aside")
                snapshot(journey, AFTER)
                assert turns(journey, session) == before_rewind
                terminal.send("\x1b")
                wait_for(terminal, "F6 restore", present=False)
                assert turns(journey, session) == before_rewind

                terminal.send("\r")
                wait_for(terminal, "F6 restore")
                terminal.send("\x1b[17~")
                wait_for(terminal, "Conversation and workspace rewound")
                wait_for(terminal, FIRST)
                wait_for(peer, "Read the current workspace before editing again.", present=False)
                wait_for(peer, "Keep these workshop notes")
                snapshot(journey, ORIGINAL | {"index.md": AFTER["index.md"]})
                assert turns(journey, session) == {EARLIER: original_turns[EARLIER]}
                assert json_cli(journey, "sessions", "search", FIRST, "--all") == []

                terminal.send("\x7f" * len(FIRST))
                turn(terminal, "/redo")
                wait_for(terminal, "Restore conversation and workspace")
                wait_for(terminal, "F6 redo")
                terminal.send("\x1b[17~")
                wait_for(terminal, "Conversation and workspace restored")
                wait_for(peer, "Read the current workspace before editing again.")
                wait_for(peer, "Keep these workshop notes")
                snapshot(journey, AFTER)
                assert turns(journey, session) == before_rewind

                terminal.send("\x1b[19~")
                wait_for(terminal, "1/1")
                terminal.send("\r")
                wait_for(terminal, "F6 restore")
                terminal.send("\x1b[17~")
                wait_for(terminal, "Conversation and workspace rewound")
                wait_for(terminal, FIRST, present=False)

            events = journey.events(session)
            history = [event for event in events if event["event"] == "conversation_revised"]
            rewinds = [event for event in events if event["event"] == "workspace_rewound"]
            assert len(history) == 4 and len(rewinds) == 2
            for event, revision in zip(rewinds, (history[1], history[3]), strict=True):
                assert event["sequence"] == revision["sequence"] + 1
                assert event["conversation_view"] == revision["preserved"]
        finally:
            server.shutdown()
    print("Combined rewind restored visible and hidden file edits, kept peer drafts, and restored both resources with redo.")
