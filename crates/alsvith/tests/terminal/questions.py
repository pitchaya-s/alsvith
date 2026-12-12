import json
import signal
import subprocess
import threading
import uuid

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Fixture, tool_call, turn, wait_for
from .goals import stop_supervisor
from .layouts import resize
from .recovery import Journey, kill_owner, provider


PROMPT = "Ask how to prepare the workshop brief."
RESULT = "Workshop preferences received."
FORM = {"questions": [
    {"id": "format", "prompt": "What format should the brief use?", "mode": "single", "allow_text": True,
     "choices": [{"id": "memo", "label": "Short memo"},
                 {"id": "outline", "label": "Outline", "detail": "One heading per topic"}]},
    {"id": "topics", "prompt": "What should it cover?", "mode": "multiple",
     "choices": [{"id": "schedule", "label": "Schedule"},
                 {"id": "venue", "label": "Venue"}, {"id": "budget", "label": "Budget"}]},
    {"id": "note", "prompt": "Any constraints?", "mode": "text"},
]}
ANSWERS = {"format": ["outline"], "topics": ["schedule", "budget"], "note": "Keep café details."}
REPLY = {"kind": "answered", "answers": ANSWERS}


class QuestionProvider(Fixture):
    requests = []

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last.get("tool_call_id") == "preferences":
            self.chat_choice({"content": RESULT})
        elif last["content"] == PROMPT:
            self.chat_choice(tool_call("preferences", "user_ask", FORM), "tool_calls")
        else:
            super().send_chat_reply(request)


def pending(journey, session):
    result = journey.cli("question", "list", session, "--json", check=False)
    if result.returncode and f"session {session} does not exist" in result.stderr:
        return []
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def answer(journey, target, answers, *, socket=None, check=True):
    args = ["--socket", str(socket)] if socket else journey.arguments
    return subprocess.run([BINARY, *args, "question", "answer", target],
                          input=json.dumps(answers), text=True, capture_output=True,
                          check=check, timeout=8, env=journey.env)


def receipt_payload():
    last = QuestionProvider.requests[-1]["messages"][-1]
    assert last["tool_call_id"] == "preferences", last
    return json.loads(last["content"])["output"]


def operator_backend(root):
    with provider(QuestionProvider) as server:
        try:
            journey = Journey(root, "operator-cli", server.server_port)
            request = str(uuid.uuid4())
            with journey.tty("run", "--request-id", request, "--json", "--wait-for-review", PROMPT) as owner:
                entry, = wait_for_value(lambda: pending(journey, request))
                target = entry["target"]["id"]
                assert entry["target"]["task"] == {"session_id": request, "request_id": request}
                assert entry["form"]["questions"][0]["choices"][1]["id"] == "outline"
                assert not journey.reviews(request)
                assert not any(event["event"] == "question_replied" for event in journey.events(request))
                wrong = answer(journey, target, {**ANSWERS, "format": ["missing"]}, check=False)
                assert wrong.returncode == 2 and "unknown choice" in wrong.stderr
                assert pending(journey, request)[0]["target"]["id"] == target

                owner.kill(signal.SIGSTOP)
                answer(journey, target, ANSWERS)
                answer(journey, target, ANSWERS)
                different = answer(journey, target, {**ANSWERS, "note": "Something else"}, check=False)
                assert different.returncode == 2 and "already has a reply" in different.stderr
                saved = journey.events(request)
                recorded, = [event for event in saved if event["event"] == "question_replied"]
                assert recorded["reply"] == REPLY
                assert not any(event["event"] == "tool_finished" for event in saved)
                kill_owner(owner)

            assert journey.receipt(request)["status"] == "interrupted"
            assert pending(journey, request) == []
            journey.cli("queue", "recover", request, "--json")
            assert journey.receipt(request)["status"] == "completed"
            assert json.loads(receipt_payload()) == REPLY, receipt_payload()
            assert any(tool["function"]["name"] == "user_ask"
                       for tool in QuestionProvider.requests[-1]["tools"])
            events = journey.events(request)
            assert sum(event["event"] == "question_asked" for event in events) == 1
            assert sum(event["event"] == "question_replied" for event in events) == 1
            assert sum(event["event"] == "tool_finished" for event in events) == 1
            meta = journey.cli("sessions", "export", request).stdout
            assert ANSWERS["note"] not in meta and "question_replied" in meta

            branch = journey.cli("sessions", "branch", request).stdout.strip()
            copied = journey.events(branch)
            assert copied == [dict(event, session_id=branch) for event in events]
            assert pending(journey, branch) == []

            output = journey.cli("run", "--json", PROMPT).stdout
            assert "question_asked" not in output and "operator input is unavailable" in output
            assert all(tool["function"]["name"] != "user_ask"
                       for tool in QuestionProvider.requests[-2].get("tools", []))

            cancelled = str(uuid.uuid4())
            with journey.tty("run", "--request-id", cancelled, "--json", "--wait-for-review", PROMPT) as owner:
                entry, = wait_for_value(lambda: pending(journey, cancelled))
                target = entry["target"]["id"]
                journey.cli("queue", "cancel", cancelled)
                stale = answer(journey, target, ANSWERS, check=False)
                assert stale.returncode != 0
                owner.expect(pexpect.EOF)
            assert owner.exitstatus == 130
            assert pending(journey, cancelled) == []
            assert not any(event["event"] == "question_replied" for event in journey.events(cancelled))

            queued = json.loads(journey.cli("run", "--background", "--json", PROMPT).stdout)
            socket = journey.workspace.parent / "data" / "control.sock"
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                def from_socket(*args):
                    return subprocess.check_output([BINARY, "--socket", str(socket), *args],
                                                   env=journey.env, text=True, timeout=8)
                session = queued["session_id"]
                entry, = wait_for_value(lambda: json.loads(from_socket("question", "list", session, "--json")))
                target = entry["target"]["id"]
                assert json.loads(from_socket("question", "show", target, "--json"))["form"] == entry["form"]
                from_socket("question", "skip", target)
                wait_for_value(lambda: journey.receipt(queued["request_id"])["status"] == "completed")
                assert json.loads(receipt_payload()) == {"kind": "skipped"}
                stop_supervisor(worker)
        finally:
            server.shutdown()
    print("Questions validated choices, recovered a committed reply after a kill, and accepted a skip over the supervisor socket")


def operator_terminal(root):
    started = threading.Event()
    release = threading.Event()

    class HeldQuestion(QuestionProvider):
        def send_chat_reply(self, request):
            if request["messages"][-1]["content"] == PROMPT:
                started.set()
                assert release.wait(timeout=12)
            super().send_chat_reply(request)

    def configure(settings):
        settings["ui"] = {"keys": {"question": {"f6": "question.accept", "enter": "none"}}}

    with provider(HeldQuestion) as server:
        journey = Journey(root, "operator-terminal", server.server_port, configure)
        try:
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, PROMPT)
                assert started.wait(timeout=8)
                terminal.send("Keep this draft")
                wait_for(terminal, "> Keep this draft")
                release.set()
                wait_for(terminal, "What format should the brief use?")
                wait_for(terminal, "F6 next")
                screen = terminal.logfile_read.text()
                assert screen.index("▎  " + PROMPT) < screen.index("Question 1 of 3"), screen
                assert "Keep this draft" not in screen
                session = journey.cli("sessions", "list").stdout.split()[0]
                entry, = pending(journey, session)
                target = entry["target"]["id"]
                terminal.send("\x1b")
                wait_for(terminal, "> Keep this draft")
                wait_for(terminal, "F4 questions")
                assert pending(journey, session)[0]["target"]["id"] == target
                terminal.send("\x1bOS")  # F4 reopens the pending question.
                wait_for(terminal, "What format should the brief use?")
                terminal.send("\t")
                wait_for(terminal, "Your answer")
                terminal.send("\t")
                wait_for(terminal, "Short memo")
                terminal.send("\x1b[B")
                wait_for(terminal, "> Outline")
                terminal.send("\r")
                wait_for(terminal, "> Outline")
                terminal.send("\x1b[17~")
                wait_for(terminal, "What should it cover?")
                terminal.send(" \x1b[B\x1b[B ")
                wait_for(terminal, "> [x] Budget")
                wait_for(terminal, "[x] Schedule")
                terminal.send("\x1b[17~")
                wait_for(terminal, "Any constraints?")
                terminal.send("\x1b[200~Keep café details.\x1b[201~")
                wait_for(terminal, "Keep café details.")
                terminal.send("\x1b")
                wait_for(terminal, "> Keep this draft")
                terminal.send("\x1bOS")
                wait_for(terminal, "Question 3 of 3")
                wait_for(terminal, "Keep café details.")
                terminal.send("\x1b[Z")
                wait_for(terminal, "> [x] Budget")
                terminal.send("\x1b[17~")
                wait_for(terminal, "Keep café details.")

                resize(terminal, 16, 5)
                wait_for(terminal, "Enlarge")
                terminal.send("\x1b[17~")
                assert pending(journey, session)[0]["target"]["id"] == target
                resize(terminal, 80, 9)
                wait_for(terminal, "Any constraints?")
                wait_for(terminal, "Keep café details.")
                wait_for(terminal, "F6 send")
                wait_for(terminal, "▎  " + PROMPT)
                resize(terminal, 118, 29)
                wait_for(terminal, "Your answer")
                wait_for(terminal, "Keep café details.")
                wait_for(terminal, "F6 send")
                terminal.send("\x1b[17~")
                wait_for(terminal, RESULT)
                wait_for(terminal, "Ready")
                wait_for(terminal, "> Keep this draft")
                assert json.loads(receipt_payload()) == REPLY
                assert pending(journey, session) == []
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
        finally:
            release.set()
            server.shutdown()
    print("Terminal answered single, multiple, and Unicode text prompts with a rebound key and kept the conversation draft through resize")


def delegated_question(root):
    kickoff = "Let a planning agent choose the workshop brief format."
    finished = "Planning agent replied to the operator."

    class ChildQuestion(QuestionProvider):
        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["content"] == kickoff:
                return self.chat_choice(tool_call("planner-call", "agents_delegate", {
                    "profile": "planner", "task": PROMPT,
                }), "tool_calls")
            if last.get("tool_call_id") == "planner-call":
                return self.chat_choice({"content": finished})
            super().send_chat_reply(request)

    def configure(settings):
        settings["ui"] = {"questions": {"auto_open": "manual"}}
        settings["agents"]["general"].update({
            "budgets": {"steps": 8, "tool_calls": 8, "output_tokens": 1024},
            "delegation": {"profiles": ["planner"], "max_children": 1,
                           "child_budget": {"steps": 3, "tool_calls": 2,
                                            "wall_seconds": 30, "output_tokens": 256}},
        })
        settings["agents"]["planner"] = {}
        settings["profiles"]["planner"] = {"agent": "planner", "tools": {
            "default": "off", "include": ["user_ask"],
        }}

    with provider(ChildQuestion) as server:
        journey = Journey(root, "child-question", server.server_port, configure)
        try:
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, kickoff)
                wait_for(terminal, "Review pending | agents_delegate")
                parent = journey.cli("sessions", "list").stdout.split()[0]
                terminal.sendcontrol("y")
                wait_for(terminal, "F4 questions")
                entry, = pending(journey, parent)
                child = entry["target"]["task"]["session_id"]
                assert child != parent
                activity = json.loads(journey.cli("agents", "activity", parent, "--json").stdout)
                assert activity["questions"][0]["target"] == entry["target"]
                terminal.send("\x1bOS")
                wait_for(terminal, "Child planner")
                wait_for(terminal, "Ctrl+N skip")
                terminal.sendcontrol("n")
                wait_for(terminal, finished)
                wait_for(terminal, "Ready")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
            event, = [event for event in journey.events(child) if event["event"] == "question_replied"]
            assert event["reply"] == {"kind": "skipped"}
            assert pending(journey, parent) == []
        finally:
            server.shutdown()
    print("The parent terminal opened a direct child's question and continued the delegation after a skip")
