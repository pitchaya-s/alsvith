import json
import threading
import time
import uuid

from .background import wait_for_value
from .fixture import Fixture, connection, tool_call, wait_for
from .goals import history, reply, start, state, stop_supervisor, wait_for_goal
from .recovery import Journey, kill_owner, provider


def dependent_goals(root):
    revise_graph(root)
    verified_handoff(root)
    reassign_after_checkpoint(root)


def revise_graph(root):
    journey = Journey(root, "revise-goal-graph", 9)
    first = start(journey, "Draft the dataset summary", "Confirm figures", "--paused")
    second = start(journey, "Review the numbers", "Sign off on figures", "--paused", "--after", first)
    third = start(journey, "Write the public brief", "Inspect the brief", "--paused", "--after", second)
    no_goal = str(uuid.uuid4())
    initial_sessions = journey.cli("sessions", "list").stdout

    for args, expected in [
        (("goals", "revise", first, "--after", third, "--priority", "90"), "dependency cycle"),
        (("goals", "revise", first, "--after", first), "depend on itself"),
        (("goals", "revise", third, "--after", second, "--after", second), "must be unique"),
        (("goals", "start", "Unknown prerequisite", "--acceptance", "Inspect", "--after", no_goal),
         f"prerequisite goal {no_goal} does not exist"),
        (("goals", "complete", second, "--evidence", "Reviewed"), "unfinished prerequisites"),
        (("sessions", "delete", first, "--yes"), "depends on this session"),
    ]:
        result = journey.cli(*args, check=False)
        assert result.returncode == 2 and expected in result.stderr, result.stderr

    assert journey.cli("sessions", "list").stdout == initial_sessions
    assert state(journey, first)["spec"]["priority"] == 0
    assert not state(journey, first)["prerequisites"]
    assert len(history(journey, first)) == 1

    journey.cli("goals", "cancel", first)
    journey.cli("goals", "resume", second)
    assert state(journey, second)["prerequisites"] == [{"id": first, "status": "cancelled"}]
    assert "waiting for prerequisites" in journey.cli("goals", "list").stdout
    assert json.loads(journey.cli("goals", "list", "--ready", "--json").stdout) == []

    updated = json.loads(journey.cli(
        "goals", "revise", second, "--clear-prerequisites", "--priority", "-7",
        "--objective", "Reconcile the revised figures", "--acceptance", "Verify both January totals",
        "--json",
    ).stdout)
    assert updated["spec"]["priority"] == -7
    assert updated["spec"]["objective"] == "Reconcile the revised figures"
    assert updated["spec"]["acceptance"] == "Verify both January totals"
    assert not updated["prerequisites"]
    assert [g["id"] for g in json.loads(journey.cli("goals", "list", "--ready", "--json").stdout)] == [second]
    journey.cli("sessions", "delete", first, "--yes")
    assert len(history(journey, second)) == 3
    journey.cli("goals", "complete", second, "--evidence", "Both January totals match")
    journey.cli("goals", "complete", third, "--evidence", "Inspected the public brief")
    kept = journey.cli("sessions", "delete", second, "--yes", check=False)
    assert kept.returncode == 2 and "depends on this session" in kept.stderr
    journey.cli("goals", "revise", third, "--clear-prerequisites")
    journey.cli("sessions", "delete", second, "--yes")
    assert state(journey, third)["status"] == "completed"
    print("Goal graph revisions rejected cycles, unknown IDs, premature acceptance, and prerequisite deletion")


def verified_handoff(root):
    class HandoffProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            messages = request["messages"]
            last = messages[-1]
            if last.get("tool_call_id") == "edit-handoff":
                reply(self, "verify", "The report contains the confirmed figure.")
            elif last.get("tool_call_id") == "read-handoff":
                assert "Confirmed volume 42." in last["content"]
                reply(self, "verify", "The accepted volume is 42.")
            elif "Prepare the verified handoff" in last["content"]:
                assert request["model"] == "test-model"
                self.chat_choice(tool_call("edit-handoff", "files_replace", {
                    "path": "fixture.md", "old": "Before review.", "new": "Confirmed volume 42.",
                }), "tool_calls", usage={"prompt_tokens": 112, "completion_tokens": 40})
            elif "Reconcile the internal source" in last["content"]:
                assert request["model"] == "analysis-model"
                assert "Use concise evidence notes." in json.dumps(messages)
                reply(self, "verify", "Internal checkpoint 5f6a only.")
            elif "Summarize the accepted handoff" in last["content"]:
                assert request["model"] == "analysis-model"
                assert "Internal checkpoint 5f6a only." not in json.dumps(messages)
                assert "Prepare the verified handoff" not in json.dumps(messages)
                self.chat_choice(tool_call("read-handoff", "files_read", {
                    "path": "fixture.md",
                }), "tool_calls", usage={"prompt_tokens": 100, "completion_tokens": 35})
            else:
                raise AssertionError(request)

    def configure(settings):
        settings["execution"] = {"concurrent_turns": 2}
        settings["providers"]["analysis"] = connection(
            server.server_port, model="analysis-model", tool_mode="compatible",
        )
        settings["profiles"]["analysis"] = {
            "agent": "analysis", "provider": "analysis",
        }
        settings["agents"]["analysis"] = {"instructions": "Use concise evidence notes."}

    with provider(HandoffProvider) as server:
        journey = Journey(root, "goal-handoff", server.server_port, configure)
        try:
            written = start(
                journey, "Prepare the verified handoff", "Confirm the volume.",
                "--check", "fixture.md=Confirmed volume 42.", "--priority", "12",
            )
            reviewed = json.loads(journey.cli(
                "--profile", "analysis", "goals", "start", "Reconcile the internal source",
                "--acceptance", "Human checks the original notes.", "--json",
            ).stdout)["id"]
            summary = start(
                journey, "Summarize the accepted handoff", "Use the verified figure.",
                "--after", written, "--after", reviewed, "--priority", "50",
                "--check", "fixture.md=Confirmed volume 42.", "--paused",
            )
            assigned = json.loads(
                journey.cli("--profile", "analysis", "goals", "assign", summary, "--json").stdout
            )
            assert assigned["profile"] == "analysis" and assigned["model"].startswith("analysis/analysis-model")
            assert assigned["status"] == "paused"
            journey.cli("goals", "resume", summary)
            expiring = start(
                journey, "Held until the source is accepted", "Check the source.",
                "--after", reviewed, "--max-seconds", "1",
            )
            ready = json.loads(journey.cli("goals", "list", "--ready", "--json").stdout)
            assert [g["id"] for g in ready] == [written, reviewed]
            manual = journey.cli("--profile", "analysis", "run", "--resume", summary,
                                 "--background", "Run this before prerequisites", check=False)
            assert manual.returncode == 2 and "use goal controls" in manual.stderr, manual.stderr

            with journey.tty("queue", "serve", "--worker", "analysis") as first:
                wait_for(first, "Queue worker · analysis")
                review, = wait_for_value(lambda: journey.reviews(written))
                assert wait_for_goal(journey, reviewed, "awaiting_verification")["turns"] == 1
                assert journey.file.read_text() == "Before review.\n"
                assert state(journey, summary)["turns"] == 0
                assert json.loads(journey.cli("queue", "list", summary, "--json").stdout) == []
                busy = journey.cli("goals", "revise", written, "--priority", "42", check=False)
                assert busy.returncode == 2 and "between settled turns" in busy.stderr, busy.stderr
                journey.cli("review", "approve", review["review"]["id"])
                assert wait_for_goal(journey, written, "completed")["current_request"] is None
                assert state(journey, summary)["turns"] == 0
                assert journey.file.read_text() == "Confirmed volume 42.\n"
                assert wait_for_goal(journey, expiring, "exhausted")["turns"] == 0
                kill_owner(first)

            with journey.tty("queue", "serve", "--worker", "analysis") as restarted:
                wait_for(restarted, "Queue worker · analysis")
                time.sleep(0.35)
                assert state(journey, summary)["turns"] == 0
                journey.cli("goals", "complete", reviewed, "--evidence", "Compared the original notes")
                completed = wait_for_goal(journey, summary, "completed")
                assert completed["turns"] == 1 and completed["spent"]["input_tokens"] == 255
                assert all(dep["status"] == "completed" for dep in completed["prerequisites"])
                events = journey.events(summary)
                assert [e["name"] for e in events if e["event"] == "tool_started"] == ["files_read"]
                assert len(HandoffProvider.requests) == 5, HandoffProvider.requests
                stop_supervisor(restarted)
            assert restarted.exitstatus == 0, restarted.logfile_read.text()
        finally:
            server.shutdown()
    print("Two queue workers ran independent prerequisites, preserved a human review across restart, and gated the dependent handoff")


def reassign_after_checkpoint(root):
    requested = threading.Event()
    steering_saved = threading.Event()

    class CheckpointProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            messages = json.dumps(request["messages"])
            assert request["model"] == "test-model"
            if "Use the supplied correction." in messages:
                assert "Need the final source number." in messages
                assert "The final source number is 42." in messages
                reply(self, "verify", "The corrected source number is ready for review.")
            else:
                if "Keep the evidence in this session." not in messages:
                    requested.set()
                    assert steering_saved.wait(timeout=8)
                reply(self, "blocked", "Need the final source number.")

    def configure(settings):
        settings["providers"]["another"] = connection(server.server_port, model="different-model")
        settings["profiles"]["another"] = {"provider": "another"}
        settings["profiles"]["editor"] = {"agent": "editor", "provider": "local"}
        settings["agents"]["editor"] = {"instructions": "Use the supplied correction."}

    with provider(CheckpointProvider) as server:
        journey = Journey(root, "goal-reassignment", server.server_port, configure)
        try:
            goal = start(journey, "Summarize the source number", "Check against the source.")
            with journey.tty("queue", "serve", "--worker", "editor") as worker:
                assert requested.wait(timeout=8)
                active_request = state(journey, goal)["current_request"]
                correction = json.loads(journey.cli(
                    "run", "--resume", goal, "--steer", active_request, "--enqueue", "--json",
                    "Keep the evidence in this session.",
                ).stdout)
                steering_saved.set()
                blocked = wait_for_goal(journey, goal, "blocked")
                assert journey.receipt(correction["request_id"])["status"] == "completed"
                late = journey.cli(
                    "run", "--resume", goal, "--steer", active_request, "--enqueue",
                    "Send this to the settled turn.", check=False,
                )
                assert late.returncode == 2 and "current turn is running" in late.stderr, late.stderr
                refusal = journey.cli("--profile", "another", "goals", "assign", goal, check=False)
                assert refusal.returncode == 2 and "original model or workspace scope" in refusal.stderr
                assert state(journey, goal)["profile"] == "general"

                journey.cli("goals", "revise", goal, "--acceptance", "The final source number is 42.")
                journey.cli("--profile", "editor", "goals", "assign", goal)
                assert state(journey, goal)["status"] == "paused"
                journey.cli("goals", "resume", goal)
                reviewed = wait_for_goal(journey, goal, "awaiting_verification")
                assert reviewed["profile"] == "editor" and reviewed["turns"] == 2
                assert reviewed["spent"]["input_tokens"] == blocked["spent"]["input_tokens"] + 155
                assert len(CheckpointProvider.requests) == 3
                assert any("Assigned from general to editor" in e["detail"] for e in history(journey, goal))
                stop_supervisor(worker)
            assert worker.exitstatus == 0, worker.logfile_read.text()
        finally:
            steering_saved.set()
            server.shutdown()
    print("Reassignment preserved checkpoint and spending under the original recipient and rejected moving existing history to another model")
