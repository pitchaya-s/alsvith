import json
from pathlib import Path
import subprocess
import sys
from threading import Event
from time import sleep

from .background import wait_for_value
from .fixture import BINARY, Fixture, wait_for
from .goals import stop_supervisor
from .queued_tools import admission, advertised, batch
from .recovery import Journey, provider
from .stdio_mcp import process_tree_stopped


HTTP_TOOL = "mcp__calendar__lookup"
STDIO_TOOL = "mcp__library__lookup"


def submit(journey, prompt):
    endpoint = journey.workspace.parent / "data" / "control.sock"
    output = subprocess.check_output(
        [BINARY, "--socket", str(endpoint), "run", "--background", "--json", prompt],
        env=journey.env, text=True, timeout=7, stderr=subprocess.PIPE,
    )
    receipt = json.loads(output)
    assert receipt["status"] == "queued"
    return receipt["request_id"]


def supervisor_mcp(root):
    discover, release = Event(), Event()
    log = root / "supervisor-stdio.jsonl"
    fixture = Path(__file__).with_name("stdio_server.py").resolve()

    class PooledMcp(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []
        listings = []

        def send_chat_reply(self, request):
            latest = request["messages"][-1]
            if latest["role"] == "tool":
                self.chat_choice({"content": "The calendar and library both returned receipts."})
                return
            self.chat_choice(batch({
                HTTP_TOOL: {"query": "workshop"},
                STDIO_TOOL: {"query": "workshop"},
            }), "tool_calls")

        def mcp(self, request):
            if request["method"] == "tools/list":
                self.listings.append(request["id"])
                discover.set()
                assert release.wait(timeout=12)
            try:
                super().mcp(request)
            except (BrokenPipeError, ConnectionResetError):
                pass  # A cancelled turn can close its connection while discovery waits.

    with provider(PooledMcp) as server:
        def configure(settings):
            settings["execution"] = {"concurrent_turns": 2}
            settings["mcp"] = {
                "calendar": {"url": f"http://127.0.0.1:{server.server_port}/mcp-calendar"},
                "library": {"command": [sys.executable, str(fixture), str(log), "supervisor"],
                            "tools": {"default": "off", "include": ["lookup"]}},
            }
            settings["profiles"]["secondary"] = {"agent": "general", "provider": "local"}
            settings["policies"] = {"automatic": {"integration": "allow"}}
            settings["defaults"] = {"policy": "automatic"}

        journey = Journey(root, "lazy-supervisor-connectors", server.server_port, configure)

        try:
            with journey.tty("queue", "serve", "--listen", "--worker", "secondary") as worker:
                wait_for(worker, "Control socket")
                sleep(0.6)
                assert not PooledMcp.mcp_requests and not discover.is_set() and not log.exists()
                assert not PooledMcp.requests

                first = submit(journey, "Check the workshop in the calendar and library.")
                assert discover.wait(timeout=8), worker.logfile_read.text()
                second = submit(journey, "Find the next workshop in the calendar and library.")
                for request in [first, second]:
                    assert admission(journey, request)["mcp"]["calendar"] == {"state": "deferred"}
                    wait_for_value(lambda: journey.receipt(request)["status"] == "running")
                assert not PooledMcp.requests
                release.set()
                for request in [first, second]:
                    wait_for_value(lambda: journey.receipt(request)["status"] == "completed")

                third = submit(journey, "Reuse the two discovered workshop tools.")
                snapshot = admission(journey, third)["mcp"]
                assert set(snapshot["calendar"]["tools"]) == {HTTP_TOOL}
                assert set(snapshot["library"]["tools"]) == {STDIO_TOOL}
                wait_for_value(lambda: journey.receipt(third)["status"] == "completed")

                catalogs = [advertised(request) for request in PooledMcp.requests
                            if request["messages"][-1]["role"] == "user"]
                assert len(catalogs) == 3
                assert all({name for name in names if name.startswith("mcp__")} == {HTTP_TOOL, STDIO_TOOL}
                           for names in catalogs)
                assert PooledMcp.mcp_methods.count("server/discover") == 1
                assert PooledMcp.mcp_methods.count("tools/list") == 1
                assert len(PooledMcp.approved_calls) == 3
                lines = [json.loads(line) for line in log.read_text().splitlines()]
                started, = [row for row in lines if row["method"] == "started"]
                assert sum(row["method"] == "tools/list" for row in lines) == 1
                assert sum(row["method"] == "tools/call" for row in lines) == 3
                stop_supervisor(worker)
            wait_for_value(lambda: process_tree_stopped(started))

            discover.clear()
            release.clear()
            PooledMcp.listings.clear()
            model_requests = len(PooledMcp.requests)
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                first = submit(journey, "Cancel the workshop inquiry while tool discovery is waiting.")
                assert discover.wait(timeout=8), worker.logfile_read.text()
                second = submit(journey, "Finish the other workshop inquiry.")
                wait_for_value(lambda: journey.receipt(second)["status"] == "running")
                journey.cli("queue", "cancel", first)
                wait_for_value(lambda: journey.receipt(first)["status"] == "cancelled")
                wait_for_value(lambda: len(PooledMcp.listings) == 2)
                assert len(PooledMcp.requests) == model_requests
                release.set()
                wait_for_value(lambda: journey.receipt(second)["status"] == "completed")
                assert len(PooledMcp.approved_calls) == 4
                stop_supervisor(worker)
            lines = [json.loads(line) for line in log.read_text().splitlines()]
            started = [row for row in lines if row["method"] == "started"]
            assert len(started) >= 2
            wait_for_value(lambda: all(process_tree_stopped(row) for row in started))
        finally:
            release.set()
            server.shutdown()
    print("Idle workers made zero MCP starts. Socket turns shared one connection per server, and cancellation let the waiting turn complete")


def discovery_timeout(root):
    discover, release = Event(), Event()

    class SlowDiscovery(Fixture):
        requests = []
        mcp_methods = []
        mcp_requests = []
        approved_calls = []

        def send_chat_reply(self, request):
            self.chat_choice({"content": "The workshop note is ready."})

        def mcp(self, request):
            if request["method"] == "tools/list":
                discover.set()
                release.wait(timeout=8)
                return
            super().mcp(request)

    with provider(SlowDiscovery) as server:
        def configure(settings):
            settings["execution"] = {"concurrent_turns": 4}
            settings["mcp"] = {"calendar": {
                "url": f"http://127.0.0.1:{server.server_port}/mcp-calendar",
                "startup_timeout_sec": 1,
            }}

        journey = Journey(root, "bounded-supervisor-discovery", server.server_port, configure)
        try:
            with journey.tty("queue", "serve", "--listen") as worker:
                wait_for(worker, "Control socket")
                requests = [submit(journey, f"Continue with workshop note {index}.") for index in range(4)]
                assert discover.wait(timeout=5), worker.logfile_read.text()
                wait_for(worker, "MCP discovery timed out")
                wait_for_value(lambda: all(journey.receipt(id)["status"] == "completed" for id in requests))
                assert len(SlowDiscovery.requests) == 4 and not SlowDiscovery.approved_calls
                assert all(HTTP_TOOL not in advertised(request) for request in SlowDiscovery.requests)
                stop_supervisor(worker)
        finally:
            release.set()
            server.shutdown()
    print("Four concurrent turns completed with the available tools after discovery timed out")
