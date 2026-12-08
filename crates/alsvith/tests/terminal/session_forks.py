import json
import sqlite3

import pexpect

from .background import wait_for_value
from .fixture import Fixture, tool_call, turn, wait_for
from .patches import session_of
from .questions import ANSWERS, FORM, PROMPT, RESULT, answer, pending
from .recovery import Journey, provider


SECOND = "Write the workshop handout."
ADDENDUM = " Use headings."
THIRD = "Mark the workspace note as reviewed."
ATTACHED = "Private fixture excerpt"
EDITED = "The live note was reviewed."
PARENT_DRAFT = "An unsent note in the original conversation."
OPEN = "\x1b[19~"
CHOOSE = "\x1b[20~"


class ForkProvider(Fixture):
    requests = []

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last.get("tool_call_id") == "preferences":
            self.chat_choice({"content": RESULT})
        elif last.get("tool_call_id") == "workspace-note":
            self.chat_choice({"content": "Saved the reviewed note."})
        elif last["content"] == PROMPT:
            self.chat_choice(tool_call("preferences", "user_ask", FORM), "tool_calls")
        elif last["content"] == THIRD:
            self.chat_choice(tool_call("workspace-note", "files_replace", {
                "path": "fixture.md", "old": ATTACHED, "new": EDITED,
            }), "tool_calls")
        elif last["content"] == SECOND + ADDENDUM:
            self.chat_choice({"content": "Revised workshop handout."})
        elif last["content"].startswith(SECOND):
            assert ATTACHED in last["content"], last
            self.chat_choice({"content": "Original workshop handout."})
        else:
            assert last["content"] == "/policy full-access", last
            self.chat_choice({"content": "Literal slash prompt received."})


def branches(journey, source):
    path = journey.workspace.parent / "data" / "sessions.sqlite3"
    with sqlite3.connect(path) as database:
        return database.execute(
            "SELECT id, parent_sequence FROM sessions WHERE parent_session_id = ? ORDER BY rowid",
            (source,),
        ).fetchall()


def prepare_original(journey, terminal):
    wait_for(terminal, "Ask a question")
    turn(terminal, "/fork")
    wait_for(terminal, "No settled turns to fork from")
    terminal.send("\x1b")
    wait_for(terminal, "Fork from a turn", present=False)

    turn(terminal, PROMPT)
    wait_for(terminal, "What format should the brief use?")
    source = session_of(journey)
    question, = wait_for_value(lambda: pending(journey, source))
    answer(journey, question["target"]["id"], ANSWERS)
    wait_for(terminal, RESULT)
    wait_for(terminal, "Ready")
    turn(terminal, "/attach fixture.md")
    wait_for(terminal, "fixture.md")
    turn(terminal, SECOND)
    wait_for(terminal, "Original workshop handout.")
    wait_for(terminal, "Ready")
    turn(terminal, THIRD)
    wait_for(terminal, "Review pending | files_replace")
    terminal.sendcontrol("y")
    wait_for(terminal, "Saved the reviewed note.")
    wait_for(terminal, "Ready")
    return source


def restrict_source(journey, source):
    with journey.tty() as other:
        wait_for(other, "Ask a question")
        turn(other, f"/resume {source}")
        wait_for(other, "Saved the reviewed note.")
        turn(other, "/policy read-only")
        wait_for(other, "Read only")
    preset = json.loads(journey.cli("sessions", "preset", source, "--json").stdout)
    assert preset["policy"] == "read-only"


def fork_sessions(root):
    def configure(settings):
        settings["ui"] = {
            "layout": "split",
            "keys": {
                "global": {"f8": {"action": "session.fork", "args": {
                    "query": "workshop handout", "sort_by": "source_order", "placement": "inspector",
                }}},
                "pickers": {"forks": {"f9": "picker.accept"}},
            },
        }

    ForkProvider.requests.clear()
    with provider(ForkProvider) as server:
        try:
            journey = Journey(root, "conversation-forks", server.server_port, configure)
            journey.file.write_text(f"{ATTACHED}\n")
            with journey.tty() as terminal:
                source = prepare_original(journey, terminal)
                original = journey.events(source)
                first_end = next(event["sequence"] for event in original if event["event"] == "run_finished")
                points = json.loads(journey.cli("sessions", "turns", source, "--json").stdout)
                third, second, first = points
                assert [point["prompt"] for point in points] == [THIRD, SECOND, PROMPT]
                assert all(point["outcome"] == "completed" for point in points)
                assert first["sequence"] < first_end < second["sequence"] < third["sequence"]
                restrict_source(journey, source)

                counted = len(ForkProvider.requests)
                terminal.send(PARENT_DRAFT)
                terminal.send(OPEN)
                wait_for(terminal, "Fork from a turn")
                wait_for(terminal, "1/1")
                wait_for(terminal, PARENT_DRAFT)
                terminal.send(CHOOSE)
                wait_for(terminal, "Prompt ready to edit")
                wait_for(terminal, "Read only")
                wait_for(terminal, SECOND)
                wait_for(terminal, "Original workshop handout.", present=False)
                wait_for(terminal, "Saved the reviewed note.", present=False)
                assert ATTACHED not in terminal.logfile_read.text()
                assert RESULT in terminal.logfile_read.text()
                assert len(ForkProvider.requests) == counted
                [(branch, inherited)] = branches(journey, source)
                assert inherited == first_end
                expected = [dict(event, session_id=branch) for event in original if event["sequence"] <= first_end]
                assert journey.events(branch) == expected
                assert pending(journey, branch) == []
                assert journey.file.read_text() == f"{EDITED}\n"

                terminal.send(ADDENDUM)
                terminal.send("\r")
                wait_for(terminal, "Revised workshop handout.")
                wait_for(terminal, "Ready")
                messages = ForkProvider.requests[-1]["messages"]
                tools = ForkProvider.requests[-1].get("tools", [])
                assert "files_replace" not in {tool["function"]["name"] for tool in tools}
                assert messages[-1]["content"] == SECOND + ADDENDUM
                context = json.dumps(messages[:-1], ensure_ascii=False)
                assert RESULT in context and ANSWERS["note"] in context
                assert ATTACHED not in context and THIRD not in context and "Original workshop handout." not in context
                assert journey.events(source) == original
                turn(terminal, "/branches")
                wait_for(terminal, "Conversation branches")
                wait_for(terminal, "1/2")
                wait_for(terminal, "↳ " + SECOND + ADDENDUM)
                wait_for(terminal, "Original ·")
                terminal.send("\r")
                wait_for(terminal, PARENT_DRAFT)
                wait_for(terminal, "Saved the reviewed note.")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)

            empty, through = check_cli_forks(journey, source, first, second, first_end)
            with journey.tty() as reopened:
                wait_for(reopened, "Ask a question")
                turn(reopened, f"/resume {branch}")
                wait_for(reopened, "Revised workshop handout.")
                wait_for(reopened, "Original workshop handout.", present=False)
            assert journey.file.read_text() == f"{EDITED}\n"
            check_branch_tree(journey, source, branch, empty, through, first_end)
            check_literal_prompt(journey)
        finally:
            server.shutdown()
    print("An earlier-turn fork kept a settled operator reply, staged the prompt, preserved disk edits and the original draft, and navigated its saved branch family.")


def check_cli_forks(journey, source, first, second, first_end):
    before_count = len(branches(journey, source))
    invalid = journey.cli("sessions", "branch", source, "--before", str(first_end), check=False)
    assert invalid.returncode == 2 and "is not a settled user message" in invalid.stderr
    assert len(branches(journey, source)) == before_count

    path = journey.workspace.parent / "data" / "sessions.sqlite3"
    with sqlite3.connect(path) as database:
        search_rows = database.execute("SELECT count(*) FROM session_search").fetchone()[0]
        database.execute("""CREATE TRIGGER refuse_fork_prompt BEFORE INSERT ON branch_prompts
            BEGIN SELECT RAISE(FAIL, 'fixture refused the fork prompt'); END""")
    try:
        failed = journey.cli("sessions", "branch", source, "--before", str(second["sequence"]), check=False)
        assert failed.returncode == 2 and "fixture refused the fork prompt" in failed.stderr
        assert len(branches(journey, source)) == before_count
    finally:
        with sqlite3.connect(path) as database:
            database.execute("DROP TRIGGER refuse_fork_prompt")
            assert database.execute("SELECT count(*) FROM session_search").fetchone()[0] == search_rows

    empty = journey.cli("sessions", "branch", source, "--before", str(first["sequence"])).stdout.strip()
    assert (empty, None) in branches(journey, source)
    assert journey.events(empty) == []
    recorded = journey.cli("sessions", "preset", empty, "--json").stdout
    assert json.loads(recorded) == json.loads(journey.cli("sessions", "preset", source, "--json").stdout)
    through = journey.cli("sessions", "branch", source, "--through", str(first_end)).stdout.strip()
    assert (through, first_end) in branches(journey, source)
    assert all(event["sequence"] < second["sequence"] for event in journey.events(through))
    return empty, through


def check_branch_tree(journey, source, branch, empty, through, first_end):
    points = json.loads(journey.cli("sessions", "turns", branch, "--json").stdout)
    grandchild = journey.cli("sessions", "branch", branch, "--before", str(points[0]["sequence"])).stdout.strip()
    tree = json.loads(journey.cli("sessions", "tree", grandchild, "--json").stdout)
    assert [(node["id"], node["depth"]) for node in tree] == [
        (source, 0), (branch, 1), (grandchild, 2), (empty, 1), (through, 1),
    ]
    assert [node["prompt"] for node in tree] == [THIRD, SECOND + ADDENDUM, None, None, None]
    assert tree[2]["parent_session_id"] == branch and tree[2]["parent_sequence"] == first_end

    journey.cli("sessions", "delete", source, "--yes")
    detached = json.loads(journey.cli("sessions", "tree", grandchild, "--json").stdout)
    assert [(node["id"], node["depth"]) for node in detached] == [
        (branch, 0), (grandchild, 1), (empty, 0), (through, 0),
    ]
    assert detached[0]["parent_session_id"] == source
    counted = len(ForkProvider.requests)
    with journey.tty() as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {grandchild}")
        wait_for(terminal, RESULT)
        turn(terminal, "/fork prepare the workshop brief")
        wait_for(terminal, "1/1")
        terminal.send(CHOOSE)
        wait_for(terminal, "Edit or send the prompt")
        wait_for(terminal, PROMPT)
        wait_for(terminal, RESULT, present=False)
    [(earliest, inherited)] = branches(journey, grandchild)
    assert inherited is None and journey.events(earliest) == []
    assert len(ForkProvider.requests) == counted


def check_literal_prompt(journey):
    journey.cli("run", "/policy full-access")
    source = session_of(journey)
    with journey.tty() as terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, f"/resume {source}")
        wait_for(terminal, "Literal slash prompt received.")
        turn(terminal, "/fork /policy full-access")
        wait_for(terminal, "1/1")
        terminal.send(CHOOSE)
        wait_for(terminal, "Enter a new prompt")
        wait_for(terminal, "/policy full-access", present=False)
        assert "Ask for approval" in terminal.logfile_read.text()
        [(branch, inherited)] = branches(journey, source)
        assert inherited is None and journey.events(branch) == []
