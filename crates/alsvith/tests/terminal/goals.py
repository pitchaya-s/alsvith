import hashlib
import json
import threading
import time
from pathlib import Path

import pexpect

from .background import wait_for_value
from .fixture import Fixture, local_settings, tool_call, wait_for, write_config
from .recovery import Journey, kill_owner, provider


def persistent_goals(root):
    verified_workspace_goal(root)
    paused_goal_recovery(root)
    active_goal_restart(root)
    pending_goal_effect(root)
    bounded_goals(root)
    delegated_goal_usage(root)
    json_object_goal_contract(root)


def start(journey, objective, acceptance, *options):
    result = journey.cli("goals", "start", objective, "--acceptance", acceptance, "--json", *options)
    return json.loads(result.stdout)["id"]


def state(journey, goal):
    return json.loads(journey.cli("goals", "show", goal, "--json").stdout)


def history(journey, goal):
    return json.loads(journey.cli("goals", "history", goal, "--json").stdout)


def wait_for_goal(journey, goal, status):
    def fetch():
        snapshot = state(journey, goal)
        return snapshot if snapshot["status"] == status else None
    return wait_for_value(fetch)


def reply(handler, decision, progress, output_tokens=42):
    handler.chat_choice(
        {"content": json.dumps({"decision": decision, "progress": progress})},
        usage={"prompt_tokens": 155, "completion_tokens": output_tokens},
    )


def stop_supervisor(supervisor):
    supervisor.sendcontrol("c")
    supervisor.expect(pexpect.EOF)


def approve_next(journey, session, after=None):
    review, = wait_for_value(lambda: [
        item for item in journey.reviews(session) if item["review"]["id"] != after
    ])
    journey.cli("review", "approve", review["review"]["id"])
    return review


def verified_workspace_goal(root):
    class ProgressProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["role"] == "tool":
                reply(self, "verify", "I updated the brief. Check the handoff marker.")
                return
            # Tools are on offer, so the report schema travels in the instructions.
            assert "response_format" not in request
            assert '"decision"' in request["messages"][0]["content"]
            previous = "Verification needs more work" in last["content"]
            if previous:
                assert "fixture.md is missing its expected text" in last["content"]
            identifier, old, new = (
                ("second-edit", "Draft review.", "Ready for handoff.") if previous
                else ("first-edit", "Before review.", "Draft review.")
            )
            self.chat_choice(tool_call(identifier, "files_replace", {
                "path": "fixture.md", "old": old, "new": new,
            }), "tool_calls", usage={"prompt_tokens": 100, "completion_tokens": 35})

    with provider(ProgressProvider) as server:
        journey = Journey(root, "verified-goal", server.server_port)
        try:
            goal = start(
                journey, "Update the handoff brief.", "The workspace brief is ready for handoff.",
                "--check", "fixture.md=Ready for handoff.", "--max-turns", "3",
            )
            assert state(journey, goal)["status"] == "active"
            assert not ProgressProvider.requests
            with journey.tty("queue", "serve") as supervisor:
                wait_for(supervisor, "Queue supervisor ready")
                first = approve_next(journey, goal)
                second = approve_next(journey, goal, first["review"]["id"])
                assert first["request_id"] != second["request_id"]
                done = wait_for_goal(journey, goal, "completed")
                assert done["turns"] == 2 and done["current_request"] is None
                assert done["spent"]["input_tokens"] == 510
                assert done["spent"]["output_tokens"] == 154
                assert journey.file.read_text() == "Ready for handoff.\n"
                hits = json.loads(journey.cli("sessions", "search", "Update the handoff brief", "--json").stdout)
                assert any(hit["session_id"] == goal and hit["title"] == "Update the handoff brief." for hit in hits)
                trace = history(journey, goal)
                assert [event["status"] for event in trace] == [
                    "active", "active", "awaiting_verification", "active", "active",
                    "awaiting_verification", "completed",
                ], trace
                digest = hashlib.sha256(journey.file.read_bytes()).hexdigest()
                assert trace[-1]["detail"] == f"Verified 1 workspace file checks\nfixture.md · SHA-256 {digest}"
                stop_supervisor(supervisor)
            assert supervisor.exitstatus == 0, supervisor.logfile_read.text()
        finally:
            server.shutdown()
    print("A goal continued after an unmet file check, preserved two human reviews, and verified a real workspace edit")


def paused_goal_recovery(root):
    received = threading.Event()
    release = threading.Event()

    class HeldProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["role"] == "user":
                received.set()
                assert release.wait(timeout=12)
                self.propose("old-edit")
            elif last.get("tool_call_id") == "old-edit":
                assert "proposal was skipped" in last["content"]
                self.propose("new-edit")
            else:
                reply(self, "verify", "The reviewed edit is ready for human inspection.")

        def propose(self, identifier):
            self.chat_choice(tool_call(identifier, "files_replace", {
                "path": "fixture.md", "old": "Before review.", "new": "Approved goal edit.",
            }), "tool_calls", usage={"prompt_tokens": 112, "completion_tokens": 40})

    with provider(HeldProvider) as server:
        journey = Journey(root, "pause-goal-crash", server.server_port)
        try:
            goal = start(journey, "Change the brief after review.", "Inspect the approved edit.")
            with journey.tty("--policy", "full-access", "queue", "serve") as mismatched:
                wait_for(mismatched, "Queue supervisor ready")
                blocked = wait_for_goal(journey, goal, "blocked")
                assert "original goal execution settings" in blocked["detail"]
                assert not HeldProvider.requests
                stop_supervisor(mismatched)
            journey.cli("goals", "resume", goal)

            with journey.tty("queue", "serve") as original:
                assert received.wait(timeout=8), original.logfile_read.text()
                request = state(journey, goal)["current_request"]
                journey.cli("goals", "pause", goal)
                release.set()
                wait_for_value(lambda: any(event["event"] == "run_paused" for event in journey.events(goal)))
                assert journey.receipt(request)["pause_requested"]
                assert not journey.reviews(goal)
                kill_owner(original)
            assert state(journey, goal)["status"] == "paused"
            assert journey.receipt(request)["status"] == "interrupted"
            extra = journey.cli("queue", "recover", request, "--json", check=False)
            assert extra.returncode != 0 and "resume the goal" in extra.stderr

            with journey.tty("queue", "serve") as restarted:
                wait_for(restarted, "Queue supervisor ready")
                time.sleep(0.4)
                assert len(HeldProvider.requests) == 1
                assert state(journey, goal)["status"] == "paused"
                journey.cli("goals", "resume", goal)
                review = approve_next(journey, goal)
                assert review["request_id"] == request
                result = wait_for_goal(journey, goal, "awaiting_verification")
                assert result["turns"] == 1
                assert journey.file.read_text() == "Approved goal edit.\n"
                assert sum(event["event"] == "run_recovered" for event in journey.events(goal)) == 1
                assert [event["call_id"] for event in journey.events(goal) if event["event"] == "tool_started"] == [
                    "new-edit",
                ]
                journey.cli("goals", "complete", goal, "--evidence", "Inspected the approved goal edit.")
                assert state(journey, goal)["status"] == "completed"
                stop_supervisor(restarted)
            assert restarted.exitstatus == 0, restarted.logfile_read.text()
        finally:
            release.set()
            server.shutdown()
    print("A goal kept its execution settings and pause across a supervisor crash, then recovered its request and awaited acceptance")


def bounded_goals(root):
    class ContinuingProvider(Fixture):
        requests = []

        def send_chat_reply(self, _request):
            reply(self, "continue", "Recorded partial progress.", output_tokens=80)

    def configure(settings):
        settings["execution"] = {"concurrent_turns": 1}
        settings["providers"]["local"]["pricing"] = {"test-model": {"input": 0, "output": 1}}
        settings["agents"]["general"]["budgets"] = {"output_tokens": 128}

    with provider(ContinuingProvider) as server:
        journey = Journey(root, "bounded-goals", server.server_port, configure)
        try:
            low = start(journey, "Write a low priority draft.", "Check the draft.", "--max-turns", "1")
            high = start(
                journey, "Write a priority brief.", "Review the brief.",
                "--priority", "10", "--cost-usd", "0.00021",
            )
            withdrawn = start(journey, "Do not run this withdrawn goal.", "Confirm the outcome.")
            journey.cli("goals", "cancel", withdrawn)
            expired = start(journey, "Do not run after the deadline.", "Confirm the outcome.", "--max-seconds", "1")
            time.sleep(1.05)
            with journey.tty("queue", "serve") as supervisor:
                assert wait_for_goal(journey, low, "exhausted")["turns"] == 1
                result = wait_for_goal(journey, high, "exhausted")
                assert result["turns"] == 2 and result["spent"]["cost_usd"] == 0.00016
                assert len(ContinuingProvider.requests) == 3
                assert "Write a priority brief." in ContinuingProvider.requests[0]["messages"][-1]["content"]
                assert state(journey, withdrawn)["turns"] == 0
                assert wait_for_goal(journey, expired, "exhausted")["turns"] == 0
                journey.cli("goals", "resume", low, "--max-turns", "2")
                assert wait_for_goal(journey, low, "exhausted")["turns"] == 2
                assert len(ContinuingProvider.requests) == 4
                stop_supervisor(supervisor)
            assert supervisor.exitstatus == 0, supervisor.logfile_read.text()
        finally:
            server.shutdown()
    print("Goal scheduling respected priority, cancellation, turn limits and cumulative cost")


def active_goal_restart(root):
    entered = threading.Event()
    release = threading.Event()

    class RestartProvider(Fixture):
        requests = []
        resumed_prompts = []

        def send_chat_reply(self, request):
            latest = request["messages"][-1]["content"]
            if "Previous checkpoint" not in latest:
                reply(self, "continue", "Recorded the first checkpoint.")
                return
            assert "Recorded the first checkpoint." in latest
            self.resumed_prompts.append(request)
            if len(self.resumed_prompts) == 1:
                entered.set()
                release.wait(timeout=12)
                return
            reply(self, "verify", "The handoff marker is ready for verification.")

    with provider(RestartProvider) as server:
        journey = Journey(root, "active-goal-restart", server.server_port)
        try:
            goal = start(
                journey, "Confirm the existing handoff draft.", "Verify the expected marker.",
                "--check", "fixture.md=Before review.", "--max-turns", "2",
            )
            with journey.tty("queue", "serve") as original:
                assert entered.wait(timeout=8), original.logfile_read.text()
                observed = state(journey, goal)
                assert observed["turns"] == 2
                request = observed["current_request"]
                kill_owner(original)
            assert journey.receipt(request)["status"] == "interrupted"
            with journey.tty("queue", "serve") as replacement:
                assert wait_for_goal(journey, goal, "completed")["turns"] == 2
                assert journey.receipt(request)["status"] == "completed"
                assert RestartProvider.resumed_prompts[0] == RestartProvider.resumed_prompts[1]
                assert len(RestartProvider.requests) == 3
                stop_supervisor(replacement)
            assert replacement.exitstatus == 0, replacement.logfile_read.text()
        finally:
            release.set()
            server.shutdown()
    print("The supervisor automatically recovered an active goal's second turn and verified its checkpoint")


def pending_goal_effect(root):
    entered = threading.Event()
    release = threading.Event()

    class EffectProvider(Fixture):
        requests = []
        effects = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["role"] == "tool":
                assert "acknowledged its uncertain outcome" in last["content"]
                reply(self, "verify", "The integration outcome was inspected by the operator.")
            else:
                self.chat_choice(tool_call("lookup", "mcp__fixture__lookup", {"query": "Tuesday"}), "tool_calls")

        def mcp(self, request):
            if request["method"] == "tools/call":
                self.effects.append(request["params"])
                entered.set()
                release.wait(timeout=15)
                return
            super().mcp(request)

    with provider(EffectProvider) as server:
        def integration(settings):
            settings["mcp"] = {"fixture": {"url": f"http://127.0.0.1:{server.server_port}/mcp"}}
        journey = Journey(root, "goal-pending-effect", server.server_port, integration)
        try:
            goal = start(journey, "Get the Tuesday delivery detail.", "Inspect the integration response.")
            with journey.tty("queue", "serve") as original:
                review = approve_next(journey, goal)
                request = review["request_id"]
                assert entered.wait(timeout=8)
                kill_owner(original)
            with journey.tty("queue", "serve") as replacement:
                blocked = wait_for_goal(journey, goal, "blocked")
                effect, = json.loads(journey.cli("sessions", "pending", goal, "--json").stdout)
                assert effect["id"] in blocked["detail"]
                assert blocked["current_request"] == request
                assert len(EffectProvider.requests) == 1
                release.set()
                journey.cli("sessions", "acknowledge", goal, effect["id"])
                journey.cli("goals", "resume", goal)
                verified = wait_for_goal(journey, goal, "awaiting_verification")
                assert verified["turns"] == 1 and len(EffectProvider.effects) == 1
                assert journey.receipt(request)["status"] == "completed"
                stop_supervisor(replacement)
            assert replacement.exitstatus == 0, replacement.logfile_read.text()
        finally:
            release.set()
            server.shutdown()
    print("A restarted goal required acknowledgement of its uncertain integration before recovering the same request")


def delegated_goal_usage(root):
    class AgentProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["content"] == "Review the published schedule.":
                self.chat_choice({"content": "The schedule lists Tuesday."},
                                 usage={"prompt_tokens": 130, "completion_tokens": 60})
            elif last["role"] == "tool":
                assert "The schedule lists Tuesday." in last["content"]
                reply(self, "verify", "The independent review returned Tuesday.", output_tokens=50)
            else:
                self.chat_choice(tool_call("child", "agents_delegate", {
                    "profile": "reviewer", "task": "Review the published schedule.",
                }), "tool_calls", usage={"prompt_tokens": 112, "completion_tokens": 25})

    def configure(settings):
        settings["providers"]["local"]["pricing"] = {"test-model": {"input": 0, "output": 1}}
        agent = settings["agents"]["general"]
        agent["budgets"] = {"output_tokens": 128}
        agent["delegation"] = {
            "profiles": ["reviewer"], "max_children": 1,
            "child_budget": {"output_tokens": 128, "cost_usd": 0.000128},
        }
        settings["agents"]["reviewer"] = {"instructions": "Independently review the schedule."}
        settings["profiles"]["reviewer"] = {"agent": "reviewer"}

    with provider(AgentProvider) as server:
        journey = Journey(root, "goal-child-usage", server.server_port, configure)
        try:
            goal = start(
                journey, "Have a second agent review the delivery schedule.", "Inspect the review.",
                "--cost-usd", "0.0006",
            )
            with journey.tty("queue", "serve") as supervisor:
                review = approve_next(journey, goal)
                child = review["review"]["plan"]["target"]
                result = wait_for_goal(journey, goal, "awaiting_verification")
                assert journey.receipt(child)["status"] == "completed"
                assert result["spent"]["input_tokens"] == 397
                assert result["spent"]["output_tokens"] == 135
                assert result["spent"]["cost_usd"] == 0.000135
                stop_supervisor(supervisor)
            assert supervisor.exitstatus == 0, supervisor.logfile_read.text()
        finally:
            server.shutdown()
    print("A goal's cumulative ledger included the reviewed child session's measured usage")


def json_object_goal_contract(root):
    class ObjectProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            assert "put the actual result and the requested evidence in progress" in request["messages"][-1]["content"]
            if len(self.requests) == 1:
                assert request["response_format"]["type"] == "json_schema"
                self.chat_choice({"content": "The marker is ready."})
                return
            assert request["response_format"] == {"type": "json_object"}
            if len(self.requests) == 2:
                self.chat_choice({"content": '{"decision":{"value":"verify"},"progress":"ready"}'})
            else:
                reply(self, "verify", "The marker is ready.")

    def send_schema(settings):
        settings["providers"]["local"]["structured_output"] = "schema"

    with provider(ObjectProvider) as server:
        journey = Journey(root, "goal-json-object", server.server_port, send_schema)
        try:
            goal = start(journey, "Hand off the delivery marker.", "Confirm the marker is present.",
                         "--check", "fixture.md=Before review.")
            with journey.tty("queue", "serve") as original:
                blocked = wait_for_goal(journey, goal, "blocked")
                assert "model output is not valid JSON" in blocked["detail"]
                stop_supervisor(original)
            settings = local_settings(server.server_port, tool_mode="compatible")
            settings["providers"]["local"]["structured_output"] = "json_object"
            write_config(Path(journey.arguments[1]), settings)
            journey.cli("goals", "resume", goal)
            with journey.tty("queue", "serve") as supervisor:
                blocked = wait_for_goal(journey, goal, "blocked")
                assert "does not match the requested JSON schema" in blocked["detail"]
                journey.cli("goals", "resume", goal)
                assert wait_for_goal(journey, goal, "completed")["turns"] == 3
                assert len(ObjectProvider.requests) == 3
                stop_supervisor(supervisor)
            assert supervisor.exitstatus == 0, supervisor.logfile_read.text()
        finally:
            server.shutdown()
    print("JSON object mode preserved Alsvith's schema validation before goal verification")
