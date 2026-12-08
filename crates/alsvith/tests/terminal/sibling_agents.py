import json
import sqlite3
from threading import Event, Lock

import pexpect

from .background import wait_for_value
from .fixture import Fixture, tool_call, turn, wait_for
from .goals import stop_supervisor
from .recovery import Journey, kill_owner, provider
from .supervisor_mcp import submit


ANSWER = "The workshop reviews are ready."


def sibling_provider(prompt, tasks, held):
    responses = {task: Event() for task in held}
    starts = {task: Event() for task in tasks}
    active = set()
    lock = Lock()

    class SiblingProvider(Fixture):
        requests = []
        largest_overlap = []
        finished = []

        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["content"] == prompt:
                proposals = []
                for index, task in enumerate(tasks):
                    call, = tool_call(f"reviewer-{index}", "agents_delegate", {
                        "profile": "reviewer", "task": task,
                    })["tool_calls"]
                    call["index"] = index
                    proposals.append(call)
                return self.chat_choice({"tool_calls": proposals}, "tool_calls")
            if latest["content"] in starts:
                task = latest["content"]
                with lock:
                    active.add(task)
                    self.largest_overlap.append(len(active))
                starts[task].set()
                try:
                    if task in responses:
                        assert responses[task].wait(timeout=17), task
                    self.chat_choice({"content": f"Verified {task}"})
                    self.finished.append(task)
                except (BrokenPipeError, ConnectionResetError):
                    pass  # A cancellation can close the streaming connection first.
                finally:
                    with lock:
                        active.remove(task)
                return
            self.chat_choice({"content": ANSWER})

    return SiblingProvider, starts, responses


def configure_delegation(settings, total, concurrency):
    settings["agents"]["general"]["delegation"] = {
        "profiles": ["reviewer"],
        "max_children": total,
        "child_budget": {"steps": 2, "tool_calls": 1, "output_tokens": 128},
    }
    if concurrency is not None:
        settings["agents"]["general"]["delegation"]["max_parallel_children"] = concurrency
    settings["agents"]["reviewer"] = {"instructions": "Verify one assigned workshop fact."}
    settings["profiles"]["reviewer"] = {"agent": "reviewer"}


def review_for(journey, parent, call, task):
    entry, = wait_for_value(lambda: [
        review for review in journey.reviews(parent) if review["approved"] is None
    ])
    review = entry["review"]
    assert review["call_id"] == f"reviewer-{call}", review
    assert task in review["plan"]["preview"], review
    return review


def children(journey, parent):
    return json.loads(journey.cli("agents", "list", parent, "--json").stdout)


def receipts(journey, parent):
    return [event["result"] for event in journey.events(parent) if event["event"] == "tool_finished"]


def parallel_sibling_agents(root):
    prompt = "Check the workshop plan with independent reviewers."
    tasks = ["Check the workshop date.", "Check the venue.", "Check snacks.",
             "Check seating.", "Check registration."]
    handler, starts, release = sibling_provider(prompt, tasks, [tasks[0], tasks[1], tasks[3]])
    with provider(handler) as server:
        journey = Journey(root, "parallel-sibling-agents", server.server_port,
                          lambda settings: configure_delegation(settings, 3, 2))
        try:
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, prompt)
                wait_for(terminal, tasks[0])
                parent = journey.cli("sessions", "list").stdout.split()[0]
                first = review_for(journey, parent, 0, tasks[0])
                terminal.sendcontrol("y")
                assert starts[tasks[0]].wait(timeout=8)
                wait_for(terminal, tasks[1])
                second = review_for(journey, parent, 1, tasks[1])
                terminal.sendcontrol("y")
                assert starts[tasks[1]].wait(timeout=8)
                assert not journey.reviews(parent), "the concurrency limit must hold the next review"
                assert [child["status"] for child in children(journey, parent)] == ["running", "running"]

                release[tasks[1]].set()
                wait_for(terminal, tasks[2])
                review_for(journey, parent, 2, tasks[2])
                terminal.sendcontrol("n")
                wait_for(terminal, tasks[3])
                fourth = review_for(journey, parent, 3, tasks[3])
                terminal.sendcontrol("y")
                assert starts[tasks[3]].wait(timeout=8)
                assert not release[tasks[0]].is_set() and max(handler.largest_overlap) == 2
                assert not starts[tasks[2]].is_set() and not starts[tasks[4]].is_set()
                release[tasks[3]].set()
                release[tasks[0]].set()
                wait_for(terminal, ANSWER)
                wait_for(terminal, "Ready")

                settled = receipts(journey, parent)
                assert [item["call_id"] for item in settled] == [f"reviewer-{i}" for i in range(5)]
                assert [item["status"] for item in settled] == ["completed", "completed", "denied", "completed", "invalid"]
                for index, approved in [(0, first), (1, second), (3, fourth)]:
                    result = settled[index]
                    target = approved["plan"]["target"]
                    assert result["source"] == f"session {target}"
                    answer = json.loads(journey.cli("agents", "result", parent, target, "--json").stdout)
                    assert answer["text"] == result["content"] == f"Verified {tasks[index]}"
                sent = [item["tool_call_id"] for item in handler.requests[-1]["messages"] if item["role"] == "tool"]
                assert sent == [item["call_id"] for item in settled]

                branch = journey.cli("sessions", "branch", parent).stdout.strip()
                assert receipts(journey, branch) == settled
                terminal.sendcontrol("d")
                terminal.expect(pexpect.EOF)
        finally:
            for event in release.values():
                event.set()
            server.shutdown()
    print("Terminal reviews launched bounded siblings, filled a freed slot, preserved denial and ordered receipts, and branched the result")


def cancel_sibling_agents(root):
    prompt = "Review the workshop date and venue in parallel."
    tasks = ["Read the date.", "Read the venue."]
    for concurrency in (None, 1):
        handler, starts, release = sibling_provider(prompt, tasks, tasks)
        with provider(handler) as server:
            try:
                journey = Journey(root, f"cancel-siblings-{concurrency}", server.server_port,
                                  lambda settings: configure_delegation(settings, 2, concurrency))
                with journey.tty("queue", "serve", "--listen") as worker:
                    wait_for(worker, "Control socket")
                    parent = submit(journey, prompt)
                    first = review_for(journey, parent, 0, tasks[0])
                    journey.cli("review", "approve", first["id"])
                    assert starts[tasks[0]].wait(timeout=8)
                    if concurrency is None:
                        second = review_for(journey, parent, 1, tasks[1])
                        journey.cli("review", "approve", second["id"])
                        assert starts[tasks[1]].wait(timeout=8)
                    else:
                        assert not journey.reviews(parent) and not starts[tasks[1]].is_set()
                    journey.cli("queue", "cancel", parent)
                    wait_for_value(lambda: journey.receipt(parent)["status"] == "cancelled")
                    spawned = children(journey, parent)
                    assert len(spawned) == (1 if concurrency else 2)
                    assert all(journey.receipt(child["initial_request"])["status"] == "cancelled" for child in spawned)
                    assert not journey.reviews(parent)
                    assert json.loads(journey.cli("sessions", "pending", parent, "--json").stdout) == []
                    assert [item["status"] for item in receipts(journey, parent)] == ["failed", "failed"]
                    stop_supervisor(worker)
            finally:
                for event in release.values():
                    event.set()
                server.shutdown()
    print("Cancellation settled both siblings, and a Lua concurrency limit of one restored serial approval")


def recover_sibling_agents(root):
    prompt = "Review two workshop facts and assemble one answer."
    tasks = ["Check the delayed calendar entry.", "Confirm the room name."]
    handler, starts, release = sibling_provider(prompt, tasks, [tasks[0]])
    with provider(handler) as server:
        journey = Journey(root, "recover-parallel-siblings", server.server_port,
                          lambda settings: configure_delegation(settings, 2, None))
        try:
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                parent = submit(journey, prompt)
                first = review_for(journey, parent, 0, tasks[0])
                journey.cli("review", "approve", first["id"])
                assert starts[tasks[0]].wait(timeout=8)
                second = review_for(journey, parent, 1, tasks[1])
                journey.cli("review", "approve", second["id"])
                assert starts[tasks[1]].wait(timeout=8)
                wait_for_value(lambda: journey.receipt(second["plan"]["target"])["status"] == "completed")
                assert not receipts(journey, parent), "the first result is still outstanding"
                kill_owner(worker)

            assert journey.receipt(parent)["status"] == "interrupted"
            assert {child["status"] for child in children(journey, parent)} == {"interrupted", "completed"}
            pending = json.loads(journey.cli("sessions", "pending", parent, "--json").stdout)
            assert {entry["id"] for entry in pending} == {first["id"], second["id"]}
            refused = journey.cli("queue", "recover", parent, "--json", check=False)
            assert refused.returncode != 0 and first["id"] in refused.stderr, refused.stderr
            assert len(handler.requests) == 3
            journey.cli("sessions", "acknowledge", parent, first["id"])
            database = journey.workspace.parent / "data" / "sessions.sqlite3"
            child = second["plan"]["target"]
            for call_id in ("different-proposal", second["call_id"]):
                with sqlite3.connect(database) as connection:
                    changed = connection.execute(
                        "UPDATE turn_queue SET input = json_set(input, '$.delegation.call.call_id', ?) "
                        "WHERE session_id = ? AND request_id = ?", (call_id, child, child),
                    )
                    assert changed.rowcount == 1
                if call_id != second["call_id"]:
                    mismatch = journey.cli("queue", "recover", parent, "--json", check=False)
                    assert mismatch.returncode != 0 and second["id"] in mismatch.stderr, mismatch.stderr
                    assert len(handler.requests) == 3
            recovered = journey.cli("queue", "recover", parent, "--json", check=False)
            assert recovered.returncode == 0, (recovered.stdout, recovered.stderr, journey.receipt(parent))
            assert journey.receipt(parent)["status"] == "completed"
            assert len(handler.requests) == 4 and len(children(journey, parent)) == 2
            missing, completed = receipts(journey, parent)
            assert missing["call_id"] == "reviewer-0" and missing["status"] == "failed"
            assert completed == {
                "call_id": "reviewer-1",
                "name": "agents_delegate",
                "status": "completed",
                "content": f"Verified {tasks[1]}",
                "source": f"session {second['plan']['target']}",
            }
            delivered = handler.requests[-1]["messages"][-1]
            assert delivered["tool_call_id"] == "reviewer-1" and completed["content"] in delivered["content"]
            assert not json.loads(journey.cli("sessions", "pending", parent, "--json").stdout)
        finally:
            release[tasks[0]].set()
            server.shutdown()
    print("Recovery joined the committed sibling answer and required acknowledgement only for the interrupted child")


def hold_sibling_agents(root):
    prompt = "Check the workshop timetable and directions."
    tasks = ["Verify the timetable.", "Verify the directions."]
    correction = "Use the timetable only."
    handler, starts, release = sibling_provider(prompt, tasks, [tasks[0]])
    with provider(handler) as server:
        journey = Journey(root, "hold-sibling-agents", server.server_port,
                          lambda settings: configure_delegation(settings, 2, None))
        try:
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                parent = submit(journey, prompt)
                first = review_for(journey, parent, 0, tasks[0])
                journey.cli("review", "approve", first["id"])
                assert starts[tasks[0]].wait(timeout=8)
                second = review_for(journey, parent, 1, tasks[1])
                journey.cli("queue", "pause", parent)
                journey.cli("review", "approve", second["id"])
                release[tasks[0]].set()
                wait_for_value(lambda: any(event["event"] == "run_paused" for event in journey.events(parent)))
                assert not starts[tasks[1]].is_set()
                queued = json.loads(journey.cli("run", "--resume", parent, "--steer", parent,
                                                "--enqueue", "--json", correction).stdout)
                assert queued["status"] == "queued"
                journey.cli("queue", "resume", parent)
                wait_for_value(lambda: journey.receipt(parent)["status"] == "completed")
                assert len(children(journey, parent)) == 1 and not starts[tasks[1]].is_set()
                assert [item["status"] for item in receipts(journey, parent)] == ["completed", "denied"]
                assert handler.requests[-1]["messages"][-1]["content"] == correction
                stop_supervisor(worker)
        finally:
            release[tasks[0]].set()
            server.shutdown()
    print("A pause let the active child settle, and steering discarded a reviewed sibling before dispatch")


def steer_sibling_review(root):
    prompt = "Have two reviewers check the workshop schedule."
    tasks = ["Check the morning session.", "Check the afternoon session."]
    correction = "Keep only the morning session."
    handler, starts, release = sibling_provider(prompt, tasks, [tasks[0]])
    with provider(handler) as server:
        journey = Journey(root, "steer-sibling-review", server.server_port,
                          lambda settings: configure_delegation(settings, 2, None))
        try:
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                parent = submit(journey, prompt)
                first = review_for(journey, parent, 0, tasks[0])
                journey.cli("review", "approve", first["id"])
                assert starts[tasks[0]].wait(timeout=8)
                second = review_for(journey, parent, 1, tasks[1])
                journey.cli("run", "--resume", parent, "--steer", parent, "--enqueue", correction)
                wait_for_value(lambda: not journey.reviews(parent))
                assert journey.cli("review", "approve", second["id"], check=False).returncode != 0
                assert not starts[tasks[1]].is_set()
                release[tasks[0]].set()
                wait_for_value(lambda: journey.receipt(parent)["status"] == "completed")
                assert [item["status"] for item in receipts(journey, parent)] == ["completed", "denied"]
                assert handler.requests[-1]["messages"][-1]["content"] == correction
                stop_supervisor(worker)
        finally:
            release[tasks[0]].set()
            server.shutdown()
    print("Steering closed an open sibling review while the already approved child continued")
