import threading
import time
import uuid

from .fixture import Fixture, tool_call
from .recovery import Journey, kill_owner, provider


def recovery_limits(root):
    retry_budget(root)
    reduced_context(root)
    tool_budget(root)
    wall_deadline(root)


def retry_budget(root):
    class ThrottledProvider(Fixture):
        requests = []
        arrival = []

        def send_chat_reply(self, _):
            self.arrival.append(time.time_ns() // 1_000_000)
            self.send_response(503)
            self.send_header("Retry-After", "2")
            self.send_header("Content-Length", "0")
            self.end_headers()

    def configure(settings):
        settings["agents"]["general"]["budgets"] = {"model_retries": 1}

    with provider(ThrottledProvider) as server:
        journey = Journey(root, "recover-retry-budget", server.server_port, configure)
        source = journey.workspace / "source.md"
        source.write_text("Use the approved draft.\n")
        request = str(uuid.uuid4())
        try:
            with journey.tty(
                "run", "--request-id", request, "--attach", "source.md", "--json", "Summarize the draft.",
            ) as owner:
                owner.expect_exact('"event":"model_retry_scheduled"')
                kill_owner(owner)
            source.write_text("Changed after the owner exited.\n")
            stopped = journey.cli("queue", "recover", request, "--json", check=False)
            assert stopped.returncode != 0
            assert journey.receipt(request)["status"] == "failed"
            assert len(ThrottledProvider.requests) == 2
            assert ThrottledProvider.requests[0] == ThrottledProvider.requests[1]
            assert "Use the approved draft." in ThrottledProvider.requests[1]["messages"][-1]["content"]
            events = journey.events(request)
            retry, = [event for event in events if event["event"] == "model_retry_scheduled"]
            assert ThrottledProvider.arrival[1] >= retry["retry_after_unix_ms"] - 10
            assert [event["step"] for event in events if event["event"] == "model_started"] == [1, 2]
        finally:
            server.shutdown()
    print("Recovery preserved the prior attachment, the scheduled backoff, and the spent retry slot")


def reduced_context(root):
    entered = threading.Event()
    release = threading.Event()

    class OverflowProvider(Fixture):
        requests = []
        reduced_requests = []

        def send_chat_reply(self, request):
            messages = request["messages"]
            if messages[-1]["content"] == "Save the old discussion.":
                self.chat_choice({"content": "Archived status detail. " * 70})
                return
            if any("Archived status detail." in (message.get("content") or "") for message in messages):
                self.context_rejection()
                return
            self.reduced_requests.append(request)
            if len(self.reduced_requests) == 1:
                entered.set()
                release.wait(timeout=16)
                return
            self.chat_choice({"content": "The new draft is ready."})

    def configure(settings):
        agent = settings["agents"]["general"]
        agent["budgets"] = {"model_retries": 1}
        agent["context"] = {"compaction": {"mode": "prune"}}

    with provider(OverflowProvider) as server:
        journey = Journey(root, "recover-reduced-context", server.server_port, configure)
        session, request = str(uuid.uuid4()), str(uuid.uuid4())
        try:
            journey.cli("run", "--request-id", session, "Save the old discussion.")
            with journey.tty(
                "run", "--resume", session, "--request-id", request, "--json", "Review the new draft.",
            ) as owner:
                assert entered.wait(timeout=8)
                kill_owner(owner)
            journey.cli("queue", "recover", request, "--json")
            assert journey.receipt(request)["status"] == "completed"
            events = [event for event in journey.events(session) if event["run_id"] == request]
            assert sum(event["event"] == "context_overflow_retry" for event in events) == 1
            assert [event["step"] for event in events if event["event"] == "model_started"] == [1, 1, 2]
            assert len(OverflowProvider.reduced_requests) == 2
            assert OverflowProvider.reduced_requests[0] == OverflowProvider.reduced_requests[1]
        finally:
            release.set()
            server.shutdown()
    print("Recovery reused the reduced context selected after a provider overflow")


def tool_budget(root):
    entered = threading.Event()
    release = threading.Event()

    class BoundProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            last = request["messages"][-1]
            if last.get("tool_call_id") == "first_read":
                if not entered.is_set():
                    entered.set()
                    release.wait(timeout=16)
                    return
                identifier = "second_read"
            else:
                identifier = "first_read"
            self.chat_choice(tool_call(identifier, "files_read", {"path": "fixture.md"}), "tool_calls")

    def configure(settings):
        settings["agents"]["general"]["budgets"] = {"tool_calls": 1}

    with provider(BoundProvider) as server:
        journey = Journey(root, "recover-tool-budget", server.server_port, configure)
        request = str(uuid.uuid4())
        try:
            with journey.tty("run", "--request-id", request, "--json", "Check the fixture.") as owner:
                assert entered.wait(timeout=8)
                kill_owner(owner)
            stopped = journey.cli("queue", "recover", request, "--json", check=False)
            assert stopped.returncode != 0
            assert "agent step or tool budget exhausted" in stopped.stdout
            events = journey.events(request)
            assert [event["call_id"] for event in events if event["event"] == "tool_started"] == ["first_read"]
            assert journey.receipt(request)["status"] == "failed"
        finally:
            release.set()
            server.shutdown()
    print("Recovery applied the original tool limit after a committed workspace read")


def wall_deadline(root):
    entered = threading.Event()
    release = threading.Event()

    class HeldProvider(Fixture):
        requests = []

        def send_chat_reply(self, _):
            entered.set()
            release.wait(timeout=8)

    def configure(settings):
        settings["agents"]["general"]["budgets"] = {"wall_seconds": 1}

    with provider(HeldProvider) as server:
        journey = Journey(root, "recover-wall-deadline", server.server_port, configure)
        request = str(uuid.uuid4())
        try:
            with journey.tty("run", "--request-id", request, "--json", "Review the schedule.") as owner:
                assert entered.wait(timeout=8)
                kill_owner(owner)
            time.sleep(1.1)
            stopped = journey.cli("queue", "recover", request, "--json", check=False)
            assert stopped.returncode != 0 and "turn exceeded its time limit" in stopped.stdout
            assert len(HeldProvider.requests) == 1
            assert journey.receipt(request)["status"] == "failed"
        finally:
            release.set()
            server.shutdown()
    print("Recovery honored the original wall deadline after the process was down")
