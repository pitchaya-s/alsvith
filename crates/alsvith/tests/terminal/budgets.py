import json
import threading
import uuid
from decimal import Decimal

import pexpect

from .fixture import Fixture, tool_call, turn, wait_for
from .recovery import Journey, kill_owner, provider


def model_budgets(root):
    tool_loop_token_limit(root)
    cache_cost_and_workflow_limit(root)
    compaction_budget(root)
    child_budget(root)
    reservation_after_crash(root)


def body_usage(input_tokens, output_tokens, *, read=0, write=0):
    return {
        "prompt_tokens": input_tokens,
        "completion_tokens": output_tokens,
        "prompt_tokens_details": {"cached_tokens": read, "cache_write_tokens": write},
    }


def observations(journey, session):
    return json.loads(journey.cli("sessions", "usage", session, "--json").stdout, parse_float=Decimal)


def events(result):
    return [json.loads(line, parse_float=Decimal) for line in result.stdout.splitlines()]


def configure_limits(settings, *, tokens=None, cost=None, prices=None, tools=None):
    profile = settings["profiles"]["general"]
    budget = {"output_tokens": 128}
    settings["agents"]["general"]["budgets"] = budget
    if tokens is not None:
        budget["total_tokens"] = tokens
    if cost is not None:
        budget["cost_usd"] = cost
    if prices is not None:
        settings["providers"]["local"]["pricing"] = {"test-model": prices}
    settings["providers"]["local"]["stream_usage"] = True
    profile["tools"] = {"default": "off"}
    if tools:
        profile["tools"]["include"] = tools


def tool_loop_token_limit(root):
    class ReadingProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            assert request["messages"][-1]["role"] == "user", request["messages"]
            assert request["stream_options"] == {"include_usage": True}
            self.chat_choice(
                tool_call("read-draft", "files_read", {"path": "fixture.md"}),
                "tool_calls",
                usage=body_usage(113, 31),
            )

    with provider(ReadingProvider) as server:
        journey = Journey(
            root, "budget-token-loop", server.server_port,
            lambda settings: configure_limits(settings, tokens=1400, tools=["files_read"]),
        )
        journey.file.write_text("A draft with supporting observations.\n" * 80)
        try:
            result = journey.cli("run", "--json", "Summarize the workspace draft.", check=False)
            assert result.returncode != 0, result.stdout
            trace = events(result)
            assert trace[-1]["outcome"] == "failed", trace
            assert "next model request would exceed the turn's total token budget" in trace[-1]["detail"]
            tool, = [event for event in trace if event["event"] == "tool_finished"]
            assert tool["result"]["status"] == "completed"
            assert len(ReadingProvider.requests) == 1
            spend = observations(journey, trace[0]["session_id"])
            assert spend["reported"] == {"input_tokens": 113, "output_tokens": 31}
            assert spend["requests"] == spend["unpriced_requests"] == 1
        finally:
            server.shutdown()
    print("The total token limit stopped a tool follow-up before sending a larger context")


def cache_cost_and_workflow_limit(root):
    class PricedProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            del request
            self.chat_choice({"content": "The agenda draft is ready."}, usage=body_usage(400, 80, read=200, write=100))

    def configure(settings):
        configure_limits(settings, cost=0.00018, prices={
            "input": 0.03, "output": 1, "cache_read": 0.01, "cache_write": 0.05,
        })
        settings["commands"] = {"budget-workflow": {"kind": "workflow", "workflow": "budget-workflow"}}
        settings["workflows"] = {"budget-workflow": {"steps": [
            {"prompt": "Draft the agenda."},
            {"prompt": "Review the draft and prepare the handoff."},
        ]}}

    with provider(PricedProvider) as server:
        journey = Journey(root, "budget-cost-workflow", server.server_port, configure)
        try:
            unavailable = journey.cli("--model", "unpriced-model", "run", "Say hello.", check=False)
            assert unavailable.returncode != 0 and 'pricing for model "unpriced-model"' in unavailable.stderr
            assert not PricedProvider.requests

            # The terminal renders the latest estimated cost in the context inspector.
            with journey.tty() as terminal:
                wait_for(terminal, "Ask a question")
                turn(terminal, "Draft the agenda.")
                wait_for(terminal, "The agenda draft is ready.")
                wait_for(terminal, "Ready")
                turn(terminal, "/context")
                wait_for(terminal, "Estimated charge $0.00009")
                terminal.send("\x1b")
                wait_for(terminal, "Estimated charge $0.00009", present=False)
                terminal.sendcontrol("d")
                terminal.expect_exact(pexpect.EOF)
            assert terminal.exitstatus == 0

            before = len(PricedProvider.requests)
            result = journey.cli("invoke", "budget-workflow", "--json", check=False)
            assert result.returncode != 0, result.stdout
            trace = events(result)
            assert "next model request would exceed the turn's estimated cost budget" in trace[-1]["detail"]
            assert len(PricedProvider.requests) == before + 1
            starts = [event for event in trace if event["event"] == "run_started"]
            assert len(starts) == 2
            settled, = [event for event in trace if event["event"] == "model_request_finished"]
            assert settled["usage"]["cache_read_tokens"] == 200
            assert settled["usage"]["cache_write_tokens"] == 100
            assert settled["spent"]["cost_usd"] == Decimal("0.00009"), settled
            assert settled["elapsed_ms"] >= settled["first_delta_ms"]
            summary = observations(journey, trace[0]["session_id"])
            assert summary["reported"]["cost_usd"] == Decimal("0.00009")
            assert summary["unsettled_requests"] == summary["unpriced_requests"] == 0
        finally:
            server.shutdown()
    print("Exact-model pricing applied cache rates, surfaced the estimate in the TUI, and capped a later workflow stage")


def compaction_budget(root):
    class CompactionProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            messages = request["messages"]
            last = messages[-1]["content"]
            if last.startswith("Earlier conversation records."):
                self.chat_choice({"content": "The archive tracks a Tuesday delivery."}, usage=body_usage(250, 64))
            elif last == "Archive the delivery status.":
                self.chat_choice({"content": "Archived Tuesday delivery. " * 60}, usage=body_usage(110, 100))
            else:
                assert any("Archived Tuesday delivery" in (message.get("content") or "") for message in messages)
                self.context_rejection()

    def configure(settings):
        configure_limits(settings, cost=0.0003, prices={"input": 0, "output": 1})
        settings["agents"]["general"]["context"] = {"compaction": {"summary_tokens": 128}}

    with provider(CompactionProvider) as server:
        journey = Journey(root, "budget-compaction", server.server_port, configure)
        session = str(uuid.uuid4())
        try:
            journey.cli("run", "--request-id", session, "Archive the delivery status.")
            result = journey.cli("run", "--resume", session, "--json", "Review the current draft.", check=False)
            assert result.returncode != 0, result.stdout
            trace = events(result)
            assert len(CompactionProvider.requests) == 3, trace
            assert [event["purpose"] for event in trace if event["event"] == "model_request_started"] == [
                "inference", "compaction",
            ]
            assert any(event["event"] == "context_checkpoint" for event in trace)
            assert "estimated cost budget" in trace[-1]["detail"]
            usage = observations(journey, session)
            assert usage["reported"]["cost_usd"] == Decimal("0.000164")
            assert usage["reserved"]["cost_usd"] == Decimal("0.000128")
        finally:
            server.shutdown()
    print("The shared cost limit accounted for a rejected inference and compaction before denying the retry")


def reservation_after_crash(root):
    received = threading.Event()
    release = threading.Event()

    class HeldProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            if request["messages"][-1]["content"] == "Draft the introduction.":
                self.chat_choice({"content": "The introduction is ready."}, usage=body_usage(110, 64))
                return
            received.set()
            release.wait(timeout=16)

    def configure(settings):
        configure_limits(settings, cost=0.000192, prices={"input": 0, "output": 1})
        settings["commands"] = {"brief": {"kind": "workflow", "workflow": "brief"}}
        settings["workflows"] = {"brief": {"steps": [
            {"prompt": "Draft the introduction."},
            {"prompt": "Prepare the final brief."},
        ]}}

    with provider(HeldProvider) as server:
        journey = Journey(root, "budget-reservation-crash", server.server_port, configure)
        request = str(uuid.uuid4())
        try:
            with journey.tty("invoke", "brief", "--request-id", request, "--json") as owner:
                assert received.wait(timeout=8)
                kill_owner(owner)
            assert journey.receipt(request)["status"] == "interrupted"
            original = observations(journey, request)
            assert original["unsettled_requests"] == 1
            assert original["reported"]["cost_usd"] == Decimal("0.000064")
            assert original["unsettled"]["cost_usd"] == Decimal("0.000128")
            stopped = journey.cli("queue", "recover", request, "--json", check=False)
            assert stopped.returncode != 0, stopped.stdout
            assert "estimated cost budget" in events(stopped)[-1]["detail"]
            assert len(HeldProvider.requests) == 2
            assert observations(journey, request) == original
            assert journey.receipt(request)["status"] == "failed"
        finally:
            release.set()
            server.shutdown()
    print("Workflow recovery retained completed usage and an unsettled cost reservation after a process kill")


def child_budget(root):
    class DelegatingProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last["content"] == "Delegate the agenda check.":
                self.chat_choice(
                    tool_call("delegate", "agents_delegate", {"profile": "reviewer", "task": "Read the agenda."}),
                    "tool_calls",
                    usage=body_usage(220, 28),
                )
            elif last["content"] == "Read the agenda.":
                self.chat_choice(
                    tool_call("read", "files_read", {"path": "fixture.md"}),
                    "tool_calls",
                    usage=body_usage(125, 96),
                )
            else:
                assert last["tool_call_id"] == "delegate", last
                assert "estimated cost budget" in last["content"], last
                self.chat_choice({"content": "The child reached its allowance."}, usage=body_usage(340, 15))

    def configure(settings):
        configure_limits(settings, tokens=12000, cost=0.0003, prices={"input": 0, "output": 1}, tools=["agents_delegate"])
        settings["agents"]["general"]["delegation"] = {
            "profiles": ["reviewer"], "max_children": 1,
            "child_budget": {
                "steps": 3, "tool_calls": 2, "output_tokens": 128,
                "total_tokens": 4000, "cost_usd": 0.000128,
            },
        }
        settings["profiles"]["general"]["tools"]["include"].append("files_read")
        settings["agents"]["reviewer"] = {"instructions": "Inspect the selected evidence."}
        settings["profiles"]["reviewer"] = {
            "agent": "reviewer",
            "tools": {"default": "off", "include": ["files_read"]},
        }

    with provider(DelegatingProvider) as server:
        journey = Journey(root, "budget-child-session", server.server_port, configure)
        session = str(uuid.uuid4())
        try:
            with journey.tty(
                "run", "--request-id", session, "--wait-for-review", "--json", "Delegate the agenda check.",
            ) as owner:
                owner.expect_exact("Waiting for review")
                review, = journey.reviews(session)
                assert "$0.000128 estimated cost limit" in review["review"]["plan"]["preview"]
                journey.cli("review", "approve", review["review"]["id"])
                owner.expect(pexpect.EOF)
            assert owner.exitstatus == 0, owner.logfile_read.text()
            assert len(DelegatingProvider.requests) == 3
            child = review["review"]["plan"]["target"]
            assert journey.receipt(child)["status"] == "failed"
            assert "estimated cost budget" in journey.events(child)[-1]["detail"]
            assert observations(journey, child)["reported"]["cost_usd"] == Decimal("0.000096")
            assert observations(journey, session)["reported"]["cost_usd"] == Decimal("0.000043")
        finally:
            server.shutdown()
    print("A reviewed child used its reserved share and the parent finished within its own allowance")
