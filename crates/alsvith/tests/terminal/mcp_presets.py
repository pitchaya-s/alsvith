from copy import deepcopy
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import threading

from .background import wait_for_value
from .fixture import BINARY, Fixture, tool_call, turn, wait_for, write_config
from .goals import stop_supervisor
from .recovery import Journey, kill_owner, provider
from .session_presets import quit_terminal


REPLY = "Workshop catalog recorded."
CHECK = "Check the workshop calendar with its lookup."
RECOVER = "Recover the open-calendar workshop request."
CALENDAR = "mcp__calendar__lookup"
NOTES = "mcp__notes__lookup"


def reopen(terminal, session):
    wait_for(terminal, "Ask a question")
    turn(terminal, f"/resume {session}")
    wait_for(terminal, REPLY)


def choose_server(terminal, name, state):
    turn(terminal, f"/mcps {name}")
    wait_for(terminal, f"Search: {name}")
    wait_for(terminal, state)


def toggle(terminal, name, state):
    choose_server(terminal, name, state)
    terminal.send(" ")
    wait_for(terminal, "MCP connections updated")


def snapshot(journey, session):
    preset = json.loads(journey.cli("sessions", "preset", session, "--json").stdout)
    return preset.get("mcp", {})


def mcp_presets(root):
    requests = []
    configured = {}
    recovering = threading.Event()
    release = threading.Event()

    class ExtensionFixture(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            names = {entry["function"]["name"] for entry in request.get("tools") or []}
            requests.append((last["content"], names))
            if last["content"] == RECOVER and not recovering.is_set():
                recovering.set()
                release.wait(timeout=12)
                return
            if last["content"] == CHECK:
                self.chat_choice(tool_call("calendar_check", CALENDAR, {"query": "Tuesday"}),
                                 finish="tool_calls")
                return
            self.chat_choice({"content": REPLY})

    with provider(ExtensionFixture) as server:
        endpoint = f"http://127.0.0.1:{server.server_port}"

        def configure(settings):
            settings["mcp"] = {
                "notes": {"url": endpoint + "/mcp-notes"},
                "calendar": {"url": endpoint + "/mcp-calendar", "enabled": False,
                             "headers": {"X-Fixture": "sample-private-value"}},
            }
            settings["profiles"]["alternate"] = {"extends": "general"}
            configured.update(deepcopy(settings))

        journey = Journey(root, "durable-mcp-selections", server.server_port, configure)
        journey.cli("run", "Open a workshop conversation.")
        session = journey.cli("sessions", "list").stdout.split()[0]
        assert NOTES in requests[-1][1] and CALENDAR not in requests[-1][1]

        with journey.tty() as terminal:
            reopen(terminal, session)
            toggle(terminal, "notes", "Connected")
            toggle(terminal, "calendar", "Disabled in Lua")
            kill_owner(terminal)
        saved = snapshot(journey, session)
        assert saved["notes"] == {"state": "disabled"}
        assert saved["calendar"]["state"] == "enabled"
        assert len(saved["calendar"]["definition"]) == 64
        assert "sample-private-value" not in json.dumps(saved) and endpoint not in json.dumps(saved)
        servers = json.loads(journey.cli("mcp", "list", "--session", session, "--json").stdout)
        assert {server["id"]: server["state"] for server in servers} == {
            "calendar": "connected", "notes": "disabled_in_session",
        }

        wrong = journey.workspace.parent / "other-workspace"
        wrong.mkdir()
        before = len(ExtensionFixture.mcp_requests)
        refused = subprocess.run(
            [BINARY, *journey.arguments[:-2], "--workspace", str(wrong),
             "run", "--resume", session, "Continue in another folder."],
            env=journey.env, text=True, capture_output=True, timeout=8,
        )
        assert refused.returncode == 2 and "workspace differs" in refused.stderr
        assert len(ExtensionFixture.mcp_requests) == before

        with journey.tty() as terminal:
            reopen(terminal, session)
            choose_server(terminal, "notes", "Disabled in session")
            terminal.send("\x1b")
            wait_for(terminal, "Search: notes", present=False)
            turn(terminal, CHECK)
            wait_for(terminal, f"Review pending | {CALENDAR}")
            assert not ExtensionFixture.approved_calls
            terminal.sendcontrol("y")
            wait_for(terminal, "Ready")
            quit_terminal(terminal)
        checked, = ExtensionFixture.approved_calls
        assert checked["name"] == "lookup" and checked["arguments"] == {"query": "Tuesday"}
        calls = [path for path, method, _ in ExtensionFixture.mcp_requests if method == "tools/call"]
        assert calls == ["/mcp-calendar"]
        assert (CHECK, {CALENDAR}) in [(prompt, names & {NOTES, CALENDAR}) for prompt, names in requests]

        verify_queued_mcp(journey, session, requests, recovering, release)
        assert snapshot(journey, session) == saved
        print("Saved MCP choices restored an approved call and constrained local, socket, and recovered turns")

        queued = json.loads(journey.cli("run", "--resume", session, "--enqueue", "--json",
                                        "Use the admitted connector definition.").stdout)
        changed = deepcopy(configured)
        changed["mcp"]["calendar"]["url"] = endpoint + "/mcp-replacement"
        write_config(Path(journey.arguments[1]), changed)
        journey.cli("queue", "run", session)
        assert journey.receipt(queued["request_id"])["status"] == "completed"
        assert requests[-1][1].isdisjoint({NOTES, CALENDAR})

        verified_new_definition(journey, session, saved, ExtensionFixture.mcp_requests)
        branch = journey.cli("sessions", "branch", session).stdout.strip()
        assert snapshot(journey, branch) == snapshot(journey, session)
        with journey.tty() as terminal:
            reopen(terminal, branch)
            turn(terminal, "/profile alternate")
            wait_for(terminal, "Profiles")
            terminal.send("\r")
            wait_for(terminal, "Profile alternate loaded")
            choose_server(terminal, "calendar", "Disabled in Lua")
            terminal.send("\x1b")
            wait_for(terminal, "Search: calendar", present=False)
            choose_server(terminal, "notes", "Connected")
            terminal.send("\x1b")
            wait_for(terminal, "Search: notes", present=False)
            quit_terminal(terminal)
        assert snapshot(journey, branch) == {}
        assert snapshot(journey, session)["notes"] == {"state": "disabled"}
        stdio_selection(root, server.server_port)
    print("Changed MCP definitions stayed dormant through a rejected save and reconnect, and a branch loaded its own profile")


def verify_queued_mcp(journey, session, requests, recovering, release):
    def advertised(prompt):
        catalogs = [names & {NOTES, CALENDAR} for message, names in requests if message == prompt]
        assert catalogs and all(names == {CALENDAR} for names in catalogs), catalogs

    ordinary = "Load the saved MCP choices in a queue worker."
    journey.cli("run", "--resume", session, "--enqueue", ordinary)
    journey.cli("queue", "run", session)
    advertised(ordinary)

    socket_prompt = "Resume the calendar session from the local socket."
    socket_path = journey.workspace.parent / "data" / "control.sock"
    with journey.tty("queue", "serve", "--listen") as worker:
        wait_for(worker, "Control socket")
        receipt = json.loads(subprocess.check_output(
            [BINARY, "--socket", str(socket_path), "run", "--resume", session,
             "--background", "--json", socket_prompt],
            env=journey.env, text=True, timeout=10,
        ))
        wait_for_value(lambda: journey.receipt(receipt["request_id"])["status"] == "completed")
        stop_supervisor(worker)
    advertised(socket_prompt)

    interrupted = json.loads(journey.cli("run", "--resume", session, "--enqueue", "--json", RECOVER).stdout)
    request = interrupted["request_id"]
    try:
        with journey.tty("queue", "run", session, "--json") as worker:
            assert recovering.wait(timeout=8)
            kill_owner(worker)
        assert journey.receipt(request)["status"] == "interrupted"
        journey.cli("queue", "recover", request)
        assert journey.receipt(request)["status"] == "completed"
        assert len([message for message, _ in requests if message == RECOVER]) == 2
        advertised(RECOVER)
    finally:
        release.set()


def verified_new_definition(journey, session, saved, requests):
    def contacted():
        return any(path == "/mcp-replacement" for path, *_ in requests)

    database = journey.workspace.parent / "data" / "sessions.sqlite3"
    with sqlite3.connect(database) as db:
        db.execute("""CREATE TRIGGER refuse_mcp_selection BEFORE UPDATE ON session_presets
                      BEGIN SELECT RAISE(ABORT, 'write refused'); END""")
    with journey.tty() as terminal:
        reopen(terminal, session)
        choose_server(terminal, "calendar", "Changed · enable again")
        assert not contacted()
        terminal.sendcontrol("r")
        wait_for(terminal, "MCP connections updated")
        choose_server(terminal, "calendar", "Changed · enable again")
        terminal.send(" ")
        wait_for(terminal, "write refused")
        assert not contacted() and snapshot(journey, session) == saved
        with sqlite3.connect(database) as db:
            db.execute("DROP TRIGGER refuse_mcp_selection")
        toggle(terminal, "calendar", "Changed · enable again")
        assert contacted()
        assert snapshot(journey, session)["calendar"]["definition"] != saved["calendar"]["definition"]
        quit_terminal(terminal)


def stdio_selection(root, port):
    folder = root / "durable-stdio-choice"
    log = folder / "stdio.log"
    fixture = Path(__file__).with_name("stdio_server.py").resolve()
    configured = {}

    def configure(settings):
        settings["mcp"] = {
            "local": {"command": [sys.executable, str(fixture), str(log), "original"],
                      "enabled": False, "startup_timeout_sec": 5},
        }
        configured.update(deepcopy(settings))

    journey = Journey(root, folder.name, port, configure)
    journey.cli("run", "Start a conversation with a local connector.")
    session = journey.cli("sessions", "list").stdout.split()[0]
    assert not log.exists()
    with journey.tty() as terminal:
        reopen(terminal, session)
        toggle(terminal, "local", "Disabled in Lua")
        quit_terminal(terminal)

    connected = journey.cli("mcp", "show", "local", "--session", session, "--json")
    assert json.loads(connected.stdout)["state"] == "connected"
    started = [row["marker"] for row in map(json.loads, log.read_text().splitlines())
               if row["method"] == "started"]
    assert started == ["original", "original"]
    configured["mcp"]["local"]["command"][-1] = "replacement"
    write_config(Path(journey.arguments[1]), configured)
    prior_log = log.read_text()
    refused = journey.cli("mcp", "show", "local", "--session", session, "--json")
    assert json.loads(refused.stdout)["state"] == "definition_changed"
    assert log.read_text() == prior_log
    print("A saved stdio choice restored the same command and refused edited arguments before process startup")
