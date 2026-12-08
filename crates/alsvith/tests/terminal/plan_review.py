from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import sqlite3
import subprocess
import threading
import uuid

import pexpect

from .background import wait_for_value
from .fixture import BINARY, Fixture, tool_call, turn, wait_for
from .goals import stop_supervisor
from .layouts import position, resize
from .panels import configure as configure_panels
from .recovery import Journey, kill_owner, provider


PROMPT = "Plan a handbook update."
FEEDBACK = "Check résumé headings before changing the draft."
ORIGINAL = "# Handbook plan\n\nKeep the introduction.\n\n| Target | Check |\n|---|---|\n| Draft | Verify |"
REVISED = "# Revised handbook\n\n1. Verify the résumé headings.\n2. Set the approved status."
APPLY_PROMPT = "Apply the reviewed update and verify its status."
DONE = "The approved handbook update is complete."
F6 = "\x1b[17~"
F7 = "\x1b[18~"


class PlanProvider(Fixture):
    requests = []

    def send_chat_reply(self, request):
        last = request["messages"][-1]
        if last.get("tool_call_id") in {"plan-probe", "revision-probe", "edit-handbook"}:
            answers = {"plan-probe": ORIGINAL, "revision-probe": REVISED, "edit-handbook": DONE}
            self.chat_choice({"content": answers[last["tool_call_id"]]})
            return
        content = last["content"]
        if "\n\nApproved plan (" in content:
            delta = tool_call("edit-handbook", "files_replace", {
                "path": "fixture.md", "old": "Before review.", "new": "Approved handbook.",
            })
        elif content == PROMPT or "\n\nPlan to revise (" in content:
            revising = content != PROMPT
            delta = tool_call("revision-probe" if revising else "plan-probe", "files_replace", {
                "path": "fixture.md", "old": "Before review.", "new": "Unapproved plan edit.",
            })
            if not revising:
                read, = tool_call("survey", "files_read", {"path": "fixture.md"})["tool_calls"]
                delta["tool_calls"][0]["index"] = 1
                delta["tool_calls"].insert(0, read)
        else:
            super().send_chat_reply(request)
            return
        self.chat_choice(delta, "tool_calls")


def configure(settings):
    settings["execution"] = {"planning": {
        "apply_prompt": APPLY_PROMPT,
        "revision_instructions": "Keep the accepted terminology and emit a complete plan.",
    }}


def show(journey, id):
    return json.loads(journey.cli("plans", "show", id, "--json").stdout)


def list_plans(journey, session):
    return json.loads(journey.cli("plans", "list", session, "--json").stdout)


def original(journey):
    id = str(uuid.uuid4())
    journey.cli("run", "--plan", "--request-id", id, "--json", PROMPT)
    assert show(journey, id)["markdown"] == ORIGINAL
    return id


def applied_message(requests):
    request, = [request for request in requests
                if request["messages"][-1]["role"] == "user"
                and "\n\nApproved plan (" in request["messages"][-1]["content"]]
    return request["messages"][-1]["content"]


def plan_backend(root):
    PlanProvider.requests.clear()
    with provider(PlanProvider) as server:
        journey = Journey(root, "durable-plan", server.server_port, configure)
        try:
            starting = original(journey)
            draft = show(journey, starting)
            answer, = [event for event in journey.events(starting)
                       if event["sequence"] == draft["summary"]["sequence"]]
            assert answer["response"]["text"] == ORIGINAL
            assert journey.file.read_text() == "Before review.\n"
            assert "files_read" in [tool["function"]["name"] for tool in PlanProvider.requests[0]["tools"]]
            assert "files_replace" not in [tool["function"]["name"] for tool in PlanProvider.requests[0]["tools"]]

            other = original(journey)
            wrong = journey.cli("run", "--apply-plan", starting, "--resume", other, "--enqueue", check=False)
            assert wrong.returncode != 0 and "another conversation" in wrong.stderr
            journey.cli("plans", "discard", other)
            assert show(journey, other)["summary"]["phase"] == "discarded"
            assert show(journey, other)["markdown"] == ORIGINAL

            withdrawn = str(uuid.uuid4())
            journey.cli("run", "--revise-plan", starting, "--request-id", withdrawn, "--enqueue", FEEDBACK)
            assert show(journey, starting)["summary"]["phase"] == "revising"
            pending = journey.cli("run", "--apply-plan", starting, "--enqueue", check=False)
            assert pending.returncode != 0 and "Revision pending" in pending.stderr
            journey.cli("queue", "cancel", withdrawn)
            assert show(journey, starting)["summary"]["phase"] == "ready"

            revision = str(uuid.uuid4())
            journey.cli("run", "--revise-plan", starting, "--request-id", revision, "--json", FEEDBACK)
            assert show(journey, revision)["summary"]["previous"] == starting
            assert show(journey, revision)["markdown"] == REVISED
            assert show(journey, starting)["summary"]["phase"] == "superseded"
            stale = journey.cli("run", "--apply-plan", starting, "--enqueue", check=False)
            assert stale.returncode != 0 and "Superseded" in stale.stderr
            assert journey.file.read_text() == "Before review.\n"

            barrier = threading.Barrier(2)
            def apply(id):
                barrier.wait(timeout=10)
                return journey.cli("run", "--apply-plan", revision, "--request-id", id, "--enqueue", "--json", check=False)
            with ThreadPoolExecutor(2) as pool:
                outcomes = list(pool.map(apply, [str(uuid.uuid4()), str(uuid.uuid4())]))
            admitted, = [result for result in outcomes if result.returncode == 0]
            denied, = [result for result in outcomes if result.returncode != 0]
            receipt = json.loads(admitted.stdout)
            execution = receipt["request_id"]
            assert execution in denied.stderr and "already admitted" in denied.stderr
            assert show(journey, revision)["summary"]["execution"] == execution
            repeated = journey.cli("run", "--apply-plan", revision, "--request-id", execution, "--enqueue", "--json")
            assert json.loads(repeated.stdout) == receipt

            config = Path(journey.arguments[1])
            config.write_text(config.read_text().replace(APPLY_PROMPT, "A changed apply prompt."))
            with journey.tty("queue", "run", starting, "--json", "--wait-for-review") as worker:
                worker.expect_exact("Waiting for review")
                review, = wait_for_value(lambda: journey.reviews(starting))
                assert review["request_id"] == execution
                assert journey.file.read_text() == "Before review.\n"
                journey.cli("review", "approve", review["review"]["id"])
                worker.expect(pexpect.EOF)
            assert worker.exitstatus == 0
            assert journey.file.read_text() == "Approved handbook.\n"
            assert applied_message(PlanProvider.requests) == f"{APPLY_PROMPT}\n\nApproved plan ({revision}):\n\n{REVISED}"
        finally:
            server.shutdown()
    print("Plan admission withheld writes, rejected stale and competing approvals, and used the exact revision and saved prompt under ordinary tool review")


def plan_recovery(root):
    entered = threading.Event()
    release = threading.Event()

    class InterruptedPlan(PlanProvider):
        requests = []

        def send_chat_reply(self, request):
            content = request["messages"][-1]["content"]
            if content.startswith("Pause for an interrupted revision."):
                entered.set()
                release.wait(timeout=12)
                return
            super().send_chat_reply(request)

    with provider(InterruptedPlan) as server:
        journey = Journey(root, "interrupted-plan", server.server_port, configure)
        starting = str(uuid.uuid4())
        revision = str(uuid.uuid4())
        try:
            journey.cli("run", "--plan", "--request-id", starting, "--enqueue", PROMPT)
            database = journey.workspace.parent / "data" / "sessions.sqlite3"
            with sqlite3.connect(database) as db:
                db.execute("""CREATE TRIGGER prevent_plan_settlement BEFORE UPDATE OF status ON turn_queue
                           WHEN NEW.status = 'completed' BEGIN SELECT RAISE(ABORT, 'fixture before settlement'); END""")
            stop = journey.cli("queue", "run", starting, "--json", check=False)
            assert stop.returncode != 0 and "fixture before settlement" in stop.stdout + stop.stderr
            with sqlite3.connect(database) as db:
                assert db.execute("SELECT status FROM turn_queue WHERE request_id = ?", (starting,)).fetchone() == ("running",)
                db.execute("DROP TRIGGER prevent_plan_settlement")
            assert journey.receipt(starting)["status"] == "completed"
            assert show(journey, starting)["markdown"] == ORIGINAL

            with journey.tty("run", "--revise-plan", starting, "--request-id", revision,
                             "--json", "Pause for an interrupted revision.") as owner:
                assert entered.wait(timeout=8)
                kill_owner(owner)
            assert show(journey, revision)["summary"]["phase"] == "interrupted"
            assert show(journey, starting)["summary"]["phase"] == "revising"
            journey.cli("plans", "discard", revision)
            assert show(journey, starting)["summary"]["phase"] == "ready"
            recovered = journey.cli("queue", "recover", revision, "--json", check=False)
            assert recovered.returncode != 0 and "was discarded" in recovered.stdout + recovered.stderr
        finally:
            release.set()
            server.shutdown()
    print("Plan text survived a failed settlement, and discarding an interrupted revision made its predecessor available again")


def plan_terminal(root):
    def settings(config):
        configure(config)
        configure_panels(config)
        config["ui"]["keys"]["global"]["f7"] = {
            "action": "plan.open", "args": {"placement": "inspector", "sort_by": "source_order"},
        }
        config["ui"]["keys"]["plan"] = {"ctrl+y": "none", "f6": "plan.apply"}

    PlanProvider.requests.clear()
    with provider(PlanProvider) as server:
        journey = Journey(root, "terminal-plan", server.server_port, settings)
        try:
            with journey.tty() as terminal:
                wait_for(terminal, "Wide desk")
                turn(terminal, f"/plan {PROMPT}")
                wait_for(terminal, "Handbook plan")
                wait_for(terminal, "Ready")
                session = journey.cli("sessions", "list").stdout.split()[0]
                terminal.send("Keep this conversation draft." + F7)
                wait_for(terminal, "Saved plans")
                wait_for(terminal, "Ready to review")
                terminal.send("\r")
                wait_for(terminal, "Plan review")
                assert position(terminal, "Plan review")[1] < 38
                wait_for(terminal, "│ Target")
                assert position(terminal, "│ Target")[1] < 38
                terminal.send("r\r")
                wait_for(terminal, "Revision instructions")
                wait_for(terminal, "Enter instructions")
                terminal.send(f"\x1b[200~{FEEDBACK}\x1b[201~\r")
                wait_for(terminal, "Revised handbook")
                wait_for(terminal, "Ready")
                wait_for(terminal, "Keep this conversation draft.")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
            revised, = [plan for plan in list_plans(journey, session) if plan["phase"] == "ready"]
            revision = revised["target"]["request_id"]

            with journey.tty() as terminal:
                wait_for(terminal, "Wide desk")
                turn(terminal, f"/resume {session}")
                wait_for(terminal, "Revised handbook")
                terminal.send(F7)
                wait_for(terminal, "Ready to review")
                terminal.send("\r")
                wait_for(terminal, "Plan review")
                wait_for(terminal, "F6 run plan")
                terminal.sendcontrol("y")
                assert show(journey, revision)["summary"]["phase"] == "ready"
                resize(terminal, 20, 6)
                wait_for(terminal, "Enlarge")
                terminal.send(F6)
                assert show(journey, revision)["summary"]["phase"] == "ready"
                resize(terminal, 118, 29)
                wait_for(terminal, "F6 run plan")
                terminal.send(F6)
                wait_for(terminal, "Review pending | files_replace")
                assert journey.file.read_text() == "Before review.\n"
                terminal.sendcontrol("y")
                wait_for(terminal, DONE)
                wait_for(terminal, "Ready")
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
            assert terminal.exitstatus == 0
            assert journey.file.read_text() == "Approved handbook.\n"
            assert applied_message(PlanProvider.requests) == f"{APPLY_PROMPT}\n\nApproved plan ({revision}):\n\n{REVISED}"
        finally:
            server.shutdown()
    print("The terminal revised a docked plan, preserved the chat draft, and required the rebound approval key after restart and resize")


def plan_socket(root):
    PlanProvider.requests.clear()
    with provider(PlanProvider) as server:
        journey = Journey(root, "socket-plan", server.server_port, configure)
        starting = original(journey)
        socket = journey.workspace.parent / "data" / "control.sock"

        def control(*args):
            return subprocess.check_output([BINARY, "--socket", str(socket), *args],
                                           env=journey.env, text=True, timeout=10)
        try:
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                plan, = json.loads(control("plans", "list", starting, "--json"))
                assert plan["phase"] == "ready"
                reply = control("run", "--background", "--revise-plan", starting, "--json", FEEDBACK)
                revision = json.loads(reply)["request_id"]
                wait_for_value(lambda: journey.receipt(revision)["status"] == "completed")
                assert json.loads(control("plans", "show", revision, "--json"))["markdown"] == REVISED
                reply = control("run", "--background", "--apply-plan", revision, "--json")
                execution = json.loads(reply)["request_id"]
                reviews = lambda: json.loads(control("review", "list", starting, "--json"))
                review, = wait_for_value(reviews)
                assert journey.file.read_text() == "Before review.\n"
                control("review", "approve", review["review"]["id"])
                wait_for_value(lambda: journey.receipt(execution)["status"] == "completed")
                stop_supervisor(worker)
            assert journey.file.read_text() == "Approved handbook.\n"
            assert show(journey, revision)["summary"]["execution"] == execution
        finally:
            server.shutdown()
    print("A private socket client inspected, revised and applied a plan with a supervised edit review")
