import json
import subprocess

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Fixture, tool_call, turn, wait_for
from .goals import stop_supervisor
from .layouts import position, resize
from .recovery import Journey, kill_owner, provider
from .sibling_agents import configure_delegation, review_for
from .supervisor_mcp import submit


PROMPT = "Have two reviewers verify the workshop note independently."
ANSWER = "Workshop query settled."
NOTES = {
    "date": ("Check the workshop date.", "The workshop begins on Tuesday."),
    "venue": ("Check the workshop venue.", "The workshop is in room 315."),
}


class WorkshopProvider(Fixture):
    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last["content"] == PROMPT:
            calls = []
            for index, (task, _) in enumerate(NOTES.values()):
                call, = tool_call(f"reviewer-{index}", "agents_delegate", {
                    "profile": "reviewer", "task": task,
                })["tool_calls"]
                call["index"] = index
                calls.append(call)
            return self.chat_choice({"tool_calls": calls}, "tool_calls")
        for note, (task, _) in NOTES.items():
            if last["content"] == task:
                return self.chat_choice(tool_call(f"read-{note}", "files_read", {
                    "path": f"{note}.md",
                }), "tool_calls")
            if last.get("tool_call_id") == f"read-{note}":
                return self.chat_choice({"content": f"Finished the {note} review."})
        self.chat_choice({"content": ANSWER})


def configure(settings, auto_open):
    configure_delegation(settings, 2, None)
    settings["policies"] = {"child_reads": {"workspace_read": "ask"}}
    settings["profiles"]["reviewer"]["policy"] = "child_reads"
    settings["ui"] = {
        "reviews": {"auto_open": auto_open},
        "actions": {
            "approval-list": {
                "action": "review.open", "args": {"list": True, "sort_by": "name"},
                "label": "Browse approvals by name",
            },
            "active-tasks": {
                "action": "tasks.open", "args": {"children": "active"},
                "label": "Show active children",
            },
            "root-tasks": {
                "action": "tasks.open", "args": {"children": "hidden"},
                "label": "Show parent work",
            },
        },
        "keys": {"pickers": {
            "reviews": {"f6": "picker.accept"}, "tasks": {"f8": "picker.cancel"},
        }},
    }


def setup(root, name, auto_open):
    class Handler(WorkshopProvider):
        requests = []

    def create(port):
        journey = Journey(root, name, port, lambda settings: configure(settings, auto_open))
        for note, (_, text) in NOTES.items():
            (journey.workspace / f"{note}.md").write_text(text + "\n")
        return journey

    return Handler, create


def activity(journey, parent, *, socket=None):
    args = ("agents", "activity", parent, "--json")
    if socket is None:
        return json.loads(journey.cli(*args).stdout)
    output = subprocess.check_output(
        [BINARY, "--socket", socket, *args], env=journey.env, text=True, timeout=7,
    )
    return json.loads(output)


def pending_children(journey, parent, children):
    def snapshot():
        current = activity(journey, parent)
        if len(current["reviews"]) == 2 and len(current["children"]) == 2:
            return current

    snapshot = wait_for_value(snapshot)
    reviews = {item["subject"]: item for item in snapshot["reviews"]}
    assert set(reviews) == {"date.md", "venue.md"}, snapshot
    for name, child in children.items():
        review = reviews[f"{name}.md"]
        assert review["tool"] == "files_read"
        assert review["target"]["task"] == {"session_id": child, "request_id": child}
    return snapshot


def launch_local_children(journey, terminal):
    wait_for(terminal, "Ask a question")
    turn(terminal, PROMPT)
    wait_for(terminal, "Waiting for review")
    parent = journey.cli("sessions", "list").stdout.split()[0]
    children = {}
    for index, (name, (task, _)) in enumerate(NOTES.items()):
        review = review_for(journey, parent, index, task)
        turn(terminal, "/approval-list agents_delegate")
        wait_for(terminal, "> agents_delegate")
        terminal.send("\x1b[17~")  # F6
        wait_for(terminal, task)
        wait_for(terminal, "Review pending | agents_delegate")
        terminal.sendcontrol("y")
        wait_for(terminal, "Pending approvals")
        terminal.send("\x1b")
        wait_for(terminal, "Pending approvals", present=False)
        children[name] = review["plan"]["target"]
    return parent, children


def launch_supervised_children(journey):
    parent = submit(journey, PROMPT)
    children = {}
    for index, (name, (task, _)) in enumerate(NOTES.items()):
        review = review_for(journey, parent, index, task)
        journey.cli("review", "approve", review["id"])
        children[name] = review["plan"]["target"]
    return parent, children


def open_saved(terminal, parent):
    wait_for(terminal, "Ask a question")
    turn(terminal, f"/resume {parent}")
    wait_for(terminal, "Active elsewhere")


def dismiss(terminal, heading):
    terminal.send("\x1b")
    wait_for(terminal, heading, present=False)


def quit_terminal(terminal):
    terminal.sendcontrol("d")
    terminal.expect(pexpect.EOF)


def local_child_approvals(root):
    handler, create = setup(root, "interactive-child-approvals", "manual")
    with provider(handler) as server:
        journey = create(server.server_port)
        with journey.tty() as terminal:
            parent, children = launch_local_children(journey, terminal)
            pending_children(journey, parent, children)

            resize(terminal, 150, 34)
            child = "Child · Check the workshop venue."
            wait_for(terminal, child)
            terminal.send("Draft beside child activity")
            wait_for(terminal, "> Draft beside child activity")
            row, column = position(terminal, child)
            terminal.send(f"\x1b[<0;{column + 1};{row + 1}M")
            wait_for(terminal, "Target: venue.md")
            dismiss(terminal, "Review pending")
            wait_for(terminal, "> Draft beside child activity")

            terminal.sendcontrol("t")
            wait_for(terminal, "F3 chat")
            terminal.send("\x1bOR and the transcript")
            wait_for(terminal, "> Draft beside child activity and the transcript")
            wait_for(terminal, "F3 focus panel")
            terminal.send("\x1bOR")
            wait_for(terminal, "F3 chat")
            terminal.send("\r")
            wait_for(terminal, "Task · general")
            terminal.send("\x1b")
            wait_for(terminal, "Search:")
            dismiss(terminal, "Search:")
            terminal.sendcontrol("u")
            wait_for(terminal, "> Draft beside child activity", present=False)
            resize(terminal, 118, 29)

            turn(terminal, "/root-tasks")
            wait_for(terminal, "Tasks")
            assert "Child ·" not in terminal.logfile_read.text()
            dismiss(terminal, "Search:")

            turn(terminal, "/tasks")
            for task, _ in NOTES.values():
                wait_for(terminal, f"Child · {task}")
            wait_for(terminal, "Needs approval")
            dismiss(terminal, "Search:")

            turn(terminal, "/approval-list venue.md")
            wait_for(terminal, "venue.md")
            wait_for(terminal, "> files_read · Child reviewer")
            terminal.send("\x1b[17~")  # F6
            wait_for(terminal, "Target: venue.md")
            wait_for(terminal, f"Child reviewer · {children['venue'][:8]}")
            terminal.sendcontrol("n")
            wait_for(terminal, "No matching entries")
            dismiss(terminal, "Pending approvals")

            turn(terminal, "/active-tasks date")
            wait_for(terminal, "> Child · Check the workshop date.")
            terminal.send("\r")
            wait_for(terminal, "Target: date.md")
            terminal.sendcontrol("y")
            wait_for(terminal, "No matching entries")
            dismiss(terminal, "Search:")
            wait_for(terminal, ANSWER)

            turn(terminal, "/tasks date")
            wait_for(terminal, "> Child · Check the workshop date.")
            wait_for(terminal, "completed · reviewer")
            terminal.send("\r")
            wait_for(terminal, "Finished the date review.")
            wait_for(terminal, children["date"])
            dismiss(terminal, "Finished the date review.")
            dismiss(terminal, "Search:")
            quit_terminal(terminal)

        reads = {
            message["tool_call_id"]: message["content"]
            for request in handler.requests
            for message in request["messages"]
            if message.get("tool_call_id", "").startswith("read-")
        }
        assert NOTES["date"][1] in reads["read-date"], reads
        assert NOTES["venue"][1] not in reads["read-venue"], reads
        settled = activity(journey, parent)
        assert settled["reviews"] == [] and settled["parent"]["receipt"]["status"] == "completed"
        server.shutdown()
    print("Parent TUI browsed two waiting children, declined one exact approval, and inspected the other child's committed answer")


def supervise_child_approvals(root):
    handler, create = setup(root, "supervised-child-approvals", "local")
    with provider(handler) as server:
        journey = create(server.server_port)
        endpoint = str(journey.workspace.parent / "data" / "control.sock")
        with journey.tty("queue", "serve", "--listen") as worker:
            wait_for(worker, "Control socket")
            parent, children = launch_supervised_children(journey)
            pending = pending_children(journey, parent, children)
            assert activity(journey, parent, socket=endpoint) == pending

            with journey.tty() as observer:
                open_saved(observer, parent)
                turn(observer, "/tasks venue")
                wait_for(observer, "> Child · Check the workshop venue.")
                wait_for(observer, "F8 cancel task")
                observer.send("\x1b[19~")  # F8
                wait_for(observer, "cancelled · reviewer")
                remaining, = activity(journey, parent)["reviews"]
                assert remaining["subject"] == "date.md"
                dismiss(observer, "Search:")
                quit_terminal(observer)

            with journey.tty() as observer:
                open_saved(observer, parent)
                wait_for(observer, "1 approval")
                observer.send("\x1bOQ")  # F2
                wait_for(observer, "Target: date.md")
                wait_for(observer, f"Child reviewer · {children['date'][:8]}")
                observer.sendcontrol("y")
                wait_for(observer, ANSWER)
                quit_terminal(observer)
            assert journey.receipt(children["venue"])["status"] == "cancelled"
            assert journey.receipt(children["date"])["status"] == "completed"
            stop_supervisor(worker)
        server.shutdown()
    print("Reattached terminal cancelled one supervisor-owned child, approved the other, and loaded the saved parent answer")


def expire_child_approvals(root):
    handler, create = setup(root, "expired-child-approvals", "always")
    with provider(handler) as server:
        journey = create(server.server_port)
        with journey.tty("queue", "serve", "--listen") as worker:
            wait_for(worker, "Control socket")
            parent, children = launch_supervised_children(journey)
            pending = pending_children(journey, parent, children)

            with journey.tty() as observer:
                wait_for(observer, "Ask a question")
                turn(observer, f"/resume {parent}")
                wait_for(observer, "Review pending | files_read")
                kill_owner(worker)
                wait_for(observer, "Review pending | files_read", present=False)
                turn(observer, "/review")
                wait_for(observer, "No pending approvals")
                dismiss(observer, "Pending approvals")
                quit_terminal(observer)

            assert not activity(journey, parent)["reviews"]
            assert all(journey.receipt(child)["status"] == "interrupted" for child in children.values())
            for review in pending["reviews"]:
                rejected = journey.cli("review", "approve", review["target"]["id"], check=False)
                assert rejected.returncode != 0 and "owner" in rejected.stderr, rejected.stderr
            assert not any(request["messages"][-1]["role"] == "tool" for request in handler.requests)
        server.shutdown()
    print("A supervisor crash retired both child approvals and closed the stale terminal preview")
