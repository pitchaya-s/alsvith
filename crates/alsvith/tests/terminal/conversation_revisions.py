import json
from pathlib import Path
import sqlite3
from uuid import uuid4

from . import plan_review
from .fixture import Fixture, tool_call, turn, wait_for
from .recovery import Journey, provider


KEPT = "Set the workshop code to Iris63."
ORIGINAL = "Write the HeliotropeMemo and update the workshop status."
LATER = "Keep the late logistics decision."
STALE = "Add a note while the preview is open."
NEW = " Prepare the replacement only in chat."
FOLLOWUP = "Continue on the original timeline."
DONE = "The replacement is ready."
SAVED = "The original status was written."
PRIOR_SUMMARY = "Compacted log includes HeliotropeMemo."
DRAFT = "Keep this independent draft."


class RevisionProvider(Fixture):
    def send_chat_reply(self, request):
        messages = request["messages"]
        last = messages[-1]
        text = last["content"]
        if last["role"] == "tool":
            assert last["tool_call_id"] == "original-note", last
            self.chat_choice({"content": SAVED})
        elif text.startswith("Earlier conversation records."):
            assert "HeliotropeMemo" in text, text
            self.chat_choice({"content": PRIOR_SUMMARY})
        elif text == ORIGINAL:
            self.chat_choice(tool_call("original-note", "files_replace", {
                "path": "fixture.md", "old": "Before review.", "new": "Status recorded in the workspace.",
            }), "tool_calls")
        elif text == ORIGINAL + NEW:
            history = [message["content"] for message in messages[:-1]]
            assert KEPT in history and LATER not in history and STALE not in history, history
            assert ORIGINAL not in history and SAVED not in history, history
            assert PRIOR_SUMMARY not in json.dumps(history), history
            self.chat_choice({"content": DONE})
        elif text == FOLLOWUP:
            history = [message["content"] for message in messages[:-1]]
            assert ORIGINAL in history and LATER in history and STALE in history, history
            assert DONE not in history, history
            self.chat_choice({"content": "The original logistics decision is available."})
        else:
            assert text in (KEPT, LATER, STALE), last
            self.chat_choice({"content": {
                KEPT: "Iris63 is the workshop code.",
                LATER: "The late logistics decision is recorded.",
                STALE: "The concurrent note is recorded.",
            }[text]})


def configuration(settings):
    settings["agents"]["general"]["context"] = {"compaction": {"keep_recent_turns": 1}}
    settings["ui"] = {"keys": {
        "global": {"f8": {"action": "session.timeline", "args": {"conversation": "saved", "query": "Original"}}},
        "review": {"ctrl+y": "none", "f6": "review.approve"},
    }}


def json_cli(journey, *args):
    return json.loads(journey.cli(*args, "--json").stdout)


def assert_transaction_rolls_back(journey, session, args, token):
    database = Path(journey.arguments[3]) / "sessions.sqlite3"
    with sqlite3.connect(database) as db:
        db.execute("""CREATE TRIGGER fail_conversation_gap BEFORE INSERT ON conversation_view_gaps
            BEGIN SELECT RAISE(FAIL, 'fixture failed conversation visibility'); END""")
    try:
        failed = journey.cli(*args, "--approve", token, check=False)
        assert failed.returncode != 0 and "fixture failed conversation visibility" in failed.stderr, failed
        assert json_cli(journey, "sessions", "history", session) == []
        assert not [event for event in journey.events(session) if event["event"] == "conversation_revised"]
        assert ORIGINAL in [point["prompt"] for point in json_cli(journey, "sessions", "turns", session)]
    finally:
        with sqlite3.connect(database) as db:
            db.execute("DROP TRIGGER fail_conversation_gap")


def hidden_plan(root):
    with provider(plan_review.PlanProvider) as server:
        journey = Journey(root, "plan-in-timeline", server.server_port, plan_review.configure)
        session = plan_review.original(journey)
        point, = json_cli(journey, "sessions", "turns", session)
        rewind = ("sessions", "revise", session, "--before", str(point["sequence"]))
        preview = json_cli(journey, *rewind)
        receipt = json_cli(journey, *rewind, "--approve", preview["confirmation"])
        assert plan_review.list_plans(journey, session) == []
        assert plan_review.show(journey, session)["markdown"] == plan_review.ORIGINAL
        apply = ("run", "--apply-plan", session, "--enqueue")
        denied = journey.cli(*apply, check=False)
        assert denied.returncode != 0 and "view containing this plan" in denied.stderr, denied
        assert json_cli(journey, "queue", "list", session)[0]["status"] == "completed"
        return_to = ("sessions", "revise", session, "--view", receipt["preserved"])
        preview = json_cli(journey, *return_to)
        json_cli(journey, *return_to, "--approve", preview["confirmation"])
        restored, = plan_review.list_plans(journey, session)
        assert restored["phase"] == "ready"
        admitted = json_cli(journey, *apply)
        assert admitted["status"] == "queued", admitted
        journey.cli("queue", "cancel", admitted["request_id"])


def conversation_revisions(root):
    with provider(RevisionProvider) as server:
        journey = Journey(root, "conversation-revisions", server.server_port, configuration)
        session = str(uuid4())
        journey.cli("run", "--request-id", session, KEPT)
        journey.cli("run", "--resume", session, "--policy", "approve-for-me", ORIGINAL)
        journey.cli("run", "--resume", session, LATER)
        journey.cli("compact", session)
        initial = journey.events(session)
        assert any(event["event"] == "context_checkpoint" for event in initial)
        points = {point["prompt"]: str(point["sequence"]) for point in
                  json_cli(journey, "sessions", "turns", session)}
        args = ("sessions", "revise", session, "--before", points[ORIGINAL])
        preview = json_cli(journey, *args)
        assert preview["leaving"] == 2 and preview["draft"]["prompt"] == ORIGINAL, preview
        journey.cli("run", "--resume", session, STALE)
        stale = journey.cli(*args, "--approve", preview["confirmation"], check=False)
        assert stale.returncode != 0 and "after review" in stale.stderr, stale
        preview = json_cli(journey, *args)
        assert preview["leaving"] == 3, preview
        assert_transaction_rolls_back(journey, session, args, preview["confirmation"])

        held = str(uuid4())
        journey.cli("run", "--resume", session, "--request-id", held, "--background", LATER)
        blocked = journey.cli(*args, check=False)
        assert blocked.returncode != 0 and "settle queued requests" in blocked.stderr, blocked
        journey.cli("queue", "cancel", held)

        with journey.tty() as terminal, journey.tty() as peer:
            for view in (terminal, peer):
                wait_for(view, "Ask a question")
                turn(view, f"/resume {session}")
                wait_for(view, "The concurrent note is recorded.")
            peer.send(DRAFT)
            turn(terminal, "/rewind-chat HeliotropeMemo")
            wait_for(terminal, "1/1")
            terminal.send("\r")
            wait_for(terminal, "Conversation | Local history")
            wait_for(terminal, "3 turns set aside")
            wait_for(terminal, "F6 switch history")
            terminal.send("\x1b")
            wait_for(terminal, "Conversation | Local history", present=False)
            assert json_cli(journey, "sessions", "history", session) == []
            terminal.send("\r")
            wait_for(terminal, "F6 switch history")
            terminal.send("\x1b[17~")
            wait_for(terminal, "Conversation rewound")
            wait_for(terminal, ORIGINAL)
            wait_for(terminal, "Iris63 is the workshop code.")
            wait_for(peer, "Iris63 is the workshop code.")
            wait_for(peer, DRAFT)
            wait_for(peer, "The concurrent note is recorded.", present=False)
            assert "Status recorded" in journey.file.read_text()
            assert json_cli(journey, "sessions", "search", "HeliotropeMemo", "--all") == []
            assert json_cli(journey, "sessions", "search", "Iris63", "--all")
            assert json_cli(journey, "sessions", "search", "HeliotropeMemo", "--messages", "--all") == []
            assert "HeliotropeMemo" not in journey.cli("sessions", "export", session, "--bundle").stdout
            visible = journey.cli("sessions", "show", session).stdout
            assert "Iris63" in visible and "HeliotropeMemo" not in visible, visible
            assert any(event["event"] == "context_checkpoint" for event in journey.events(session))

            terminal.send(NEW + "\r")
            wait_for(terminal, DONE)
            wait_for(terminal, "Ready")
            assert [point["prompt"] for point in json_cli(journey, "sessions", "turns", session)] == [
                ORIGINAL + NEW, KEPT,
            ]
            journal = journey.events(session)
            assert {event["text"] for event in journal if event["event"] == "user_message"} >= {
                ORIGINAL, LATER, STALE, ORIGINAL + NEW, KEPT,
            }
            peer.send("\x1b[19~")
            wait_for(peer, "Saved conversation views")
            wait_for(peer, "1/1")
            peer.send("\r")
            wait_for(peer, "Restore conversation view")
            peer.send("\x1b[17~")
            wait_for(peer, "Conversation view restored")
            wait_for(peer, DRAFT)
            wait_for(terminal, "The concurrent note is recorded.")
            wait_for(terminal, DONE, present=False)

        assert len(json_cli(journey, "sessions", "history", session)) == 2
        assert json_cli(journey, "sessions", "search", "HeliotropeMemo", "--all")
        visible = journey.cli("sessions", "show", session).stdout
        assert "HeliotropeMemo" in visible and DONE not in visible, visible
        journey.cli("run", "--resume", session, FOLLOWUP)
        assert [event["event"] for event in journey.events(session)].count("conversation_revised") == 2
        assert journey.events(session)[-1]["outcome"] == "completed"
    print("Conversation rewind and restore kept one session, preserved drafts and edits, refreshed both terminals, and used only the selected history for search, bundles and inference.")
    print("A stale preview, a queued request and a failed visibility write each stopped the conversation revision.")
    hidden_plan(root)
    print("A plan in an earlier view stayed available for inspection and required that view before execution.")
