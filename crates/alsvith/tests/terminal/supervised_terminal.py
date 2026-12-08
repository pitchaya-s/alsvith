import json
from threading import Event

import pexpect

from .background import wait_for_value
from .fixture import Fixture, turn, wait_for
from .goals import stop_supervisor
from .recovery import Journey, kill_owner, provider


EDIT = "Review the fixture edit."
ARCHIVE = "Keep the original workshop notes."
EDIT_ANSWER = "The supervisor finished the approved edit."
BRANCH_PROMPT = "This is another conversation."
BRANCH_ANSWER = "The separate conversation stays independent."
FOLLOWUP = "Summarize the supervisor handoff."
FOLLOWUP_ANSWER = "The supervised follow-up is complete."
NOTE = "Archived workshop item"
EDITED = "Changed under review.\n"


def edit_provider(entered, release):
    class Handler(Fixture):
        requests = []
        edit_attempts = 0

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last.get("tool_call_id") == "fixture_edit":
                Handler.edit_attempts += 1
                if Handler.edit_attempts == 1:
                    entered.set()
                    assert release.wait(timeout=28)
                try:
                    self.chat_choice({"content": EDIT_ANSWER})
                except (BrokenPipeError, ConnectionResetError):
                    pass  # Recovery can start after the first owner and its stream exit.
                return
            if last["content"] == ARCHIVE:
                return self.chat_choice({
                    "content": "\n".join(f"- {NOTE} {number:02}" for number in range(66)),
                })
            if last["content"] == BRANCH_PROMPT:
                return self.chat_choice({"content": BRANCH_ANSWER})
            if last["content"] == FOLLOWUP:
                return self.chat_choice({"content": FOLLOWUP_ANSWER})
            super().send_chat_reply(request)

    return Handler


def requests(journey, session):
    return json.loads(journey.cli("queue", "list", session, "--json").stdout)


def reopen(terminal, session, status):
    turn(terminal, f"/resume {session}")
    wait_for(terminal, status)


def wait_for_edit(terminal):
    wait_for(terminal, "[+]")
    wait_for(terminal, "fixture.md")


def approve_edit(terminal):
    wait_for(terminal, "F2 approvals")
    terminal.send("\x1bOQ")
    wait_for(terminal, "Review pending | files_replace")
    terminal.sendcontrol("y")


def close(terminal):
    terminal.sendcontrol("d")
    terminal.expect(pexpect.EOF)


def run_detached_from_terminal(root):
    entered, release = Event(), Event()
    handler = edit_provider(entered, release)

    def configure(settings):
        settings["ui"] = {"keys": {"global": {"f6": {
            "action": "editor.submit", "args": {"delivery": "background"},
        }}}}

    with provider(handler) as server:
        journey = Journey(root, "terminal-supervised-follow", server.server_port, configure)
        try:
            seed = journey.cli("run", "--json", ARCHIVE)
            session = json.loads(seed.stdout.splitlines()[0])["session_id"]
            with journey.tty() as sender, journey.tty() as later:
                wait_for(sender, "Ask a question")
                reopen(sender, session, "Resumed conversation")
                turn(sender, f"/background {EDIT}")
                wait_for(sender, "Queued for supervisor")
                queued, original = requests(journey, session)
                assert original["status"] == "completed"
                assert queued["status"] == "queued" and queued["scheduling"] == "background"
                assert len(handler.requests) == 1
                request = queued["request_id"]

                with journey.tty("queue", "serve", "--listen") as worker:
                    wait_for(worker, "Control socket")
                    wait_for(sender, "F2 approvals")
                    assert journey.receipt(request)["status"] == "running"
                    close(sender)

                    wait_for(later, "Ask a question")
                    reopen(later, session, "Active elsewhere")
                    wait_for(later, EDIT)
                    approve_edit(later)
                    assert entered.wait(timeout=8), later.logfile_read.text()
                    wait_for_edit(later)
                    assert journey.file.read_text() == EDITED
                    assert journey.receipt(request)["status"] == "running"
                    assert EDIT_ANSWER not in later.logfile_read.text()

                    with journey.tty() as reader:
                        wait_for(reader, "Ask a question")
                        reopen(reader, session, "Active elsewhere")
                        wait_for_edit(reader)
                        reader.send("\x1b[5~")  # Page Up anchors the reader before the active turn.
                        wait_for(reader, "[+]", present=False)
                        wait_for(reader, NOTE)
                        archived = archive_rows(reader)

                        turn(later, "/new")
                        wait_for(later, "/sessions")
                        turn(later, BRANCH_PROMPT)
                        wait_for(later, BRANCH_ANSWER)
                        wait_for(later, "Ready")
                        release.set()
                        wait_for_value(lambda: journey.receipt(request)["status"] == "completed")
                        wait_for(reader, "Ready")
                        updated = archive_rows(reader)
                        overlap = min(len(archived), len(updated))
                        assert overlap and archived[-overlap:] == updated[-overlap:], (archived, updated)
                        assert EDIT_ANSWER not in reader.logfile_read.text()
                        assert EDIT_ANSWER not in later.logfile_read.text()

                        reader.send("\x1b[1;5F")  # Ctrl+End follows the newest events again.
                        wait_for(reader, EDIT_ANSWER)
                        wait_for_edit(reader)
                        assert reader.logfile_read.text().count("[+]") == 1
                        close(reader)

                    turn(later, f"/resume {session}")
                    wait_for(later, EDIT_ANSWER)
                    assert BRANCH_ANSWER not in later.logfile_read.text()
                    later.send(FOLLOWUP)
                    later.send("\x1b[17~")  # F6 sends the draft through the supervisor.
                    wait_for(later, FOLLOWUP_ANSWER)
                    wait_for(later, "Ready")
                    assert requests(journey, session)[0]["scheduling"] == "background"
                    close(later)
                    stop_supervisor(worker)
            events = journey.events(session)
            assert sum(event["event"] == "tool_finished" for event in events) == 1
            assert handler.edit_attempts == 1
        finally:
            release.set()
            server.shutdown()
    print("A terminal queued a turn, detached during approval, and reattached to live commits while a second terminal kept its scroll position")


def archive_rows(terminal):
    return [line.strip() for line in terminal.logfile_read.text().splitlines() if NOTE in line]


def recover_attached_terminal(root):
    entered, release = Event(), Event()
    handler = edit_provider(entered, release)
    with provider(handler) as server:
        journey = Journey(root, "recover-supervised-terminal", server.server_port)
        try:
            with journey.tty("queue", "serve", "--listen") as worker, journey.tty() as terminal:
                wait_for(worker, "Control socket")
                wait_for(terminal, "Ask a question")
                turn(terminal, f"/background {EDIT}")
                approve_edit(terminal)
                assert entered.wait(timeout=8), terminal.logfile_read.text()
                wait_for_edit(terminal)
                session = journey.cli("sessions", "list").stdout.split()[0]
                request, = requests(journey, session)
                identity = request["request_id"]
                kill_owner(worker)
                release.set()
                wait_for(terminal, "Interrupted")
                assert journey.receipt(identity)["status"] == "interrupted"
                assert EDIT_ANSWER not in terminal.logfile_read.text()

                turn(terminal, "/queue")
                wait_for(terminal, "Recover interrupted turn")
                terminal.send("\r")
                wait_for(terminal, EDIT_ANSWER)
                wait_for(terminal, "Ready")
                assert terminal.logfile_read.text().count("[+]") == 1
                close(terminal)
            assert journey.receipt(identity)["status"] == "completed"
            events = journey.events(session)
            assert sum(event["event"] == "tool_finished" for event in events) == 1
            assert sum(event["event"] == "run_recovered" for event in events) == 1
            assert handler.edit_attempts == 2 and journey.file.read_text() == EDITED
        finally:
            release.set()
            server.shutdown()
    print("An attached terminal kept the committed effect after a supervisor crash and recovered the same request without dispatching the edit again")
