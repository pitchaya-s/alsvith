import json
from threading import Event

from .fixture import Fixture, turn, wait_for
from .layouts import resize
from .patches import session_of
from .recovery import Journey, provider


ORIGINAL = "Studio portfolio"
FORK = "Draft fork"
TITLE = "Café scratchpad"
PROMPT = "Review the fictional studio brief."
REPLY = "The transcript marker is workshop xenon."
DRAFT = "Keep the original composer draft"
F6 = "\x1b[17~"
F8 = "\x1b[19~"
F9 = "\x1b[20~"
ESC = "\x1b"


def metadata(journey, session):
    return json.loads(journey.cli("sessions", "details", session, "--json").stdout)


def listed(journey, *filters):
    rows = json.loads(journey.cli("sessions", "list", "--json", *filters).stdout)
    return {row["id"]: row for row in rows}


def searched(journey, query, *filters):
    return json.loads(journey.cli("sessions", "search", query, "--json", *filters).stdout)


def change_field(terminal, previous, value):
    terminal.send("\x7f" * len(previous))
    terminal.send(value)
    wait_for(terminal, value)


def open_details(terminal):
    terminal.sendcontrol("e")
    wait_for(terminal, "Conversation details")
    wait_for(terminal, "F6 save")


def organize_fork(root):
    class Studio(Fixture):
        requests = []

        def send_chat_reply(self, _request):
            self.chat_choice({"content": REPLY})

    def configure(settings):
        settings["ui"] = {
            "layout": "split",
            "keys": {
                "global": {
                    "f8": {"action": "sessions.open", "args": {
                        "query": FORK, "folder": "Studio", "tags": ["RESEARCH", "shared"],
                        "placement": "inspector",
                    }},
                    "f9": "command.archives",
                },
                "organization": {"enter": "none", "f6": "organization.save"},
            },
        }

    with provider(Studio) as server:
        try:
            journey = Journey(root, "session-organization", server.server_port, configure)
            journey.cli("run", PROMPT)
            source = session_of(journey)
            journey.cli("sessions", "rename", source, ORIGINAL)
            journey.cli("sessions", "move", source, "Studio/Planning")
            journey.cli("sessions", "tag", source, "Shared", "Research")
            child = journey.cli("sessions", "branch", source).stdout.strip()
            assert metadata(journey, child) == {
                "title": None, "folder": "Studio/Planning", "tags": ["research", "shared"],
                "archived_at": None,
            }
            journey.cli("sessions", "rename", child, FORK)
            assert set(listed(journey, "--folder", "Studio", "--tag", "research", "--tag", "SHARED")) == {
                source, child,
            }
            assert listed(journey, "--folder", "Stud") == {}
            transcript = journey.events(child)

            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, f"/resume {source}")
                wait_for(terminal, ORIGINAL)
                wait_for(terminal, REPLY)
                terminal.send(DRAFT)
                terminal.send(F8)
                wait_for(terminal, "1/1")
                wait_for(terminal, "Ctrl+E details")
                wait_for(terminal, DRAFT)
                open_details(terminal)
                change_field(terminal, FORK, "Unsaved title")
                journey.cli("sessions", "tag", child, "Priority")
                terminal.send(F6)
                wait_for(terminal, "details changed")
                wait_for(terminal, "Unsaved title")
                assert metadata(journey, child)["title"] == FORK
                assert "priority" in metadata(journey, child)["tags"]
                terminal.send(ESC)
                wait_for(terminal, "Ctrl+E details")

                open_details(terminal)
                change_field(terminal, FORK, TITLE)
                terminal.send("\t")
                change_field(terminal, "Studio/Planning", "../escape")
                terminal.send(F6)
                wait_for(terminal, "enter a folder path")
                assert metadata(journey, child)["title"] == FORK
                change_field(terminal, "../escape", "Studio/Research")
                terminal.send("\t")
                change_field(terminal, "priority, research, shared", "Priority, Research, Shared, Proofread")
                terminal.send("\t")
                terminal.send(" ")
                wait_for(terminal, "[x] Archived")

                resize(terminal, 33, 10)
                wait_for(terminal, "Resize to edit the details")
                terminal.send(F6)
                assert metadata(journey, child)["archived_at"] is None
                resize(terminal, 118, 29)
                wait_for(terminal, "[x] Archived")
                terminal.send("\r")
                assert metadata(journey, child)["archived_at"] is None
                terminal.send(F6)
                wait_for(terminal, "No matching entries")
                wait_for(terminal, DRAFT)
                assert set(listed(journey)) == {source}
                archived = metadata(journey, child)
                assert archived["title"] == TITLE and archived["folder"] == "Studio/Research"
                assert archived["tags"] == ["priority", "proofread", "research", "shared"]
                assert archived["archived_at"]

                assert searched(journey, "cafe scrat") == []
                archived_search = searched(journey, "cafe scrat", "--archive", "archived", "--tag", "proofread")
                assert [(row["session_id"], row["sequence"]) for row in archived_search] == [(child, 0)]
                messages = searched(journey, "workshop xenon", "--archive", "archived", "--messages")
                assert messages and all(row["session_id"] == child and row["sequence"] > 0 for row in messages)
                assert searched(journey, "cafe scrat", "--archive", "archived", "--messages") == []

                terminal.send(ESC)
                wait_for(terminal, DRAFT)
                terminal.send(F9)
                wait_for(terminal, "Archived conversations")
                terminal.send("caf scrat")
                wait_for(terminal, "Search: caf scrat")
                wait_for(terminal, "1/1")
                wait_for(terminal, TITLE)
                terminal.send("\r")
                wait_for(terminal, REPLY)
                wait_for(terminal, "Archived |")
                turn(terminal, "/branches")
                wait_for(terminal, ORIGINAL)
                wait_for(terminal, "↳ " + TITLE)
                wait_for(terminal, "Current · Archived")
                terminal.send(ESC)
                wait_for(terminal, "Conversation branches", present=False)
                turn(terminal, "/unarchive")
                wait_for(terminal, "Saved conversation details")
                wait_for(terminal, "Archived |", present=False)
                turn(terminal, "/branches")
                wait_for(terminal, ORIGINAL)
                terminal.send("\r")
                wait_for(terminal, DRAFT)

            assert journey.events(child) == transcript
            assert len(Studio.requests) == 1
            assert set(listed(journey, "--archive", "all")) == {source, child}
            assert set(listed(journey, "--tag", "proofread", "--folder", "Studio")) == {child}
            journey.cli("sessions", "untag", child, "PROOFREAD", "priority")
            journey.cli("sessions", "move", child, "--clear")
            journey.cli("sessions", "rename", child, "--clear")
            assert searched(journey, "cafe scrat", "--archive", "all") == []
            assert searched(journey, "proofread", "--archive", "all") == []
            assert listed(journey)[child]["title"] == PROMPT
            assert metadata(journey, child) == {
                "title": None, "folder": None, "tags": ["research", "shared"], "archived_at": None,
            }
        finally:
            server.shutdown()
    print("Session organization kept the draft and transcript, rejected a stale editor, and filtered normalized tags, folder trees, titles and archives.")


def archive_active_turn(root):
    started = Event()
    finish = Event()

    class Live(Fixture):
        def send_chat_reply(self, _request):
            started.set()
            if finish.wait(8):
                self.chat_choice({"content": "The active workshop turn finished."})

    with provider(Live) as server:
        try:
            journey = Journey(root, "archive-active-session", server.server_port)
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, "Draft workshop notes while I organize.")
                assert started.wait(8)
                source = session_of(journey)
                journey.cli("sessions", "archive", source)
                after = metadata(journey, source)
                assert after["archived_at"]
                journey.cli("sessions", "archive", source)
                assert metadata(journey, source) == after
                assert source not in listed(journey)
                finish.set()
                wait_for(terminal, "The active workshop turn finished.")
                wait_for(terminal, "Ready")
            assert journey.events(source)[-1]["outcome"] == "completed"
            assert source in listed(journey, "--archive", "archived")
        finally:
            finish.set()
            server.shutdown()
    print("Archiving during inference removed the session from the active list while the original turn completed exactly once.")


def session_organization(root):
    organize_fork(root)
    archive_active_turn(root)
