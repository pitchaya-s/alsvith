import json
import sqlite3
import threading

from .background import wait_for_value
from .fixture import Fixture, turn, wait_for
from .goals import stop_supervisor
from .recovery import Journey, kill_owner, provider
from .session_presets import quit_terminal


def find_read_tool(terminal):
    turn(terminal, "/tools")
    wait_for(terminal, "Space toggle")
    terminal.send("files_read")
    wait_for(terminal, "Search: files_read")


def session_tool_presets(root):
    tool_lists = []
    interrupted_started = threading.Event()
    release_interrupted = threading.Event()

    class NotesProvider(Fixture):
        def send_chat_reply(self, request):
            tool_lists.append({item["function"]["name"] for item in request.get("tools") or []})
            if (request["messages"][-1]["content"] == "Recover the workshop draft."
                    and not interrupted_started.is_set()):
                interrupted_started.set()
                release_interrupted.wait(timeout=10)
                return
            self.chat_choice({"content": "Sample notes recorded."})

    def configure(settings):
        settings["profiles"]["general"]["tools"] = {"default": "off", "include": ["files_read"]}
        settings["profiles"]["alternate"] = {"extends": "general"}

    def reopen(terminal, session):
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {session}")
        wait_for(terminal, "Sample notes recorded.")

    with provider(NotesProvider) as server:
        journey = Journey(root, "durable-tools", server.server_port, configure)
        journey.cli("run", "Prepare a sample discussion agenda.")
        session = journey.cli("sessions", "list").stdout.split()[0]

        def disabled(id=session):
            preset = json.loads(journey.cli("sessions", "preset", id, "--json").stdout)
            return preset.get("disabled_tools", [])

        with journey.tty() as terminal:
            reopen(terminal, session)
            find_read_tool(terminal)
            terminal.send(" ")
            wait_for(terminal, "disabled in session")
            kill_owner(terminal)
        assert disabled() == ["files_read"]

        queued = json.loads(journey.cli("run", "--resume", session, "--enqueue", "--json",
                                        "Summarize the queued notes.").stdout)
        journey.cli("queue", "run", session)
        assert journey.receipt(queued["request_id"])["status"] == "completed"

        background = json.loads(journey.cli("run", "--resume", session, "--background", "--json",
                                            "Summarize the background notes.").stdout)
        with journey.tty("queue", "serve") as worker:
            wait_for(worker, "Queue supervisor ready")
            wait_for_value(lambda: journey.receipt(background["request_id"])["status"] == "completed")
            stop_supervisor(worker)
        journey.cli("--profile", "alternate", "run", "--resume", session, "Use the alternate profile.")
        assert tool_lists == [{"files_read"}, set(), set(), set()]

        interrupted = json.loads(journey.cli("run", "--resume", session, "--enqueue", "--json",
                                            "Recover the workshop draft.").stdout)["request_id"]
        try:
            with journey.tty("queue", "run", session, "--json") as worker:
                assert interrupted_started.wait(timeout=8)
                kill_owner(worker)
            assert journey.receipt(interrupted)["status"] == "interrupted"
            journey.cli("queue", "recover", interrupted)
            assert journey.receipt(interrupted)["status"] == "completed"
            assert tool_lists[-2:] == [set(), set()]
        finally:
            release_interrupted.set()

        database = journey.workspace.parent / "data" / "sessions.sqlite3"
        with sqlite3.connect(database) as saved:
            saved.execute("""CREATE TRIGGER reject_tool_change BEFORE UPDATE ON session_presets
                             BEGIN SELECT RAISE(ABORT, 'write refused'); END""")
        with journey.tty("--profile", "alternate") as terminal:
            reopen(terminal, session)
            find_read_tool(terminal)
            wait_for(terminal, "disabled in session")
            terminal.send(" ")
            wait_for(terminal, "write refused")
            find_read_tool(terminal)
            wait_for(terminal, "disabled in session")
            assert disabled() == ["files_read"]
            terminal.send("\x1b")
            wait_for(terminal, "Space toggle", present=False)
            quit_terminal(terminal)
        with sqlite3.connect(database) as saved:
            saved.execute("DROP TRIGGER reject_tool_change")

        branch = journey.cli("sessions", "branch", session).stdout.strip()
        assert disabled(branch) == ["files_read"]
        with journey.tty() as terminal:
            reopen(terminal, branch)
            find_read_tool(terminal)
            wait_for(terminal, "disabled in session")
            terminal.send(" ")
            wait_for(terminal, "allowed")
            terminal.send("\x1b")
            wait_for(terminal, "Space toggle", present=False)
            turn(terminal, "Continue the branch with the read tool.")
            wait_for(terminal, "Continue the branch with the read tool.")
            wait_for(terminal, "Ready")
            quit_terminal(terminal)
        assert tool_lists[-1] == {"files_read"}
        assert disabled() == ["files_read"] and disabled(branch) == []
    print("Tool disables survived a terminal crash, both queue owners, interrupted recovery, a failed save, and a branch")
